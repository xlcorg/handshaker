# MCP server

The [Agent IPC contract](../../../../docs/agent-ipc-v1.md) defines the four tools and the error model. Keep the app open on the selected profile to run calls. The proxy reads the launch token after checking the endpoint. The app owns requests, environments, permissions, credentials, network calls and History.

## Verify without a window

Run `python3 .cursor/skills/control-app/scripts/drive-mcp.py doctor` for discovery on a closed profile. Expect `list_requests`, `get_request`, `describe_method` and `send_request`, in order. Each call returns `AppNotRunning`. Invalid arguments never echo raw values. No configuration is written.

Run `python3 .cursor/skills/control-app/scripts/drive-mcp.py drive` on a machine with the desktop build dependencies. The driver uses the same Rust tests as the workspace. It also supplies the freshly built executable to the app integration test.

- The proxy tests drive stdio and an isolated named pipe or Unix socket. They cover both MCP startup flows, reconnects, cancellation, out-of-order replies and rejection of oversized frames.
- The app tests cover the handshake, shared request preparation, literal overrides, server-side limits, permission changes and history writes.
- The round trip starts with MCP off, enables it, calls all four tools, uses a cached gRPC contract and sends one loopback HTTP request. It checks the transmitted body and query, redaction, truncation, attribution and permission revocation in one session.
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
