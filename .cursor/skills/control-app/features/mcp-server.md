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

Use a test profile with a saved request to a local service. Allow only that request and its environment, then connect the proxy using the MCP settings snippet. Check [agent presence](../../../../docs/agent-presence.md) with the app idle, during a slow request and after disconnect. Confirm the agent mark in History identifies the client. A manual rerun has no agent mark. Never repeat a send to resolve an unknown outcome.
