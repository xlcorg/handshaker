# Agent presence, History and future audit

Design notes · December 13, 2026 · [MCP catalog tools](agent-collections.md) · [Agent IPC v1](agent-ipc-v1.md)

## Presence contract

Handshaker only knows about a client after the profile handshake succeeds. Establish it in the background at MCP startup so a connected, idle client is visible before any tool runs. Discovery must still work offline. A connection grants no access by itself.

Use the existing [presence subscription](../src/features/shell/agentPresence.ts) and its revision guard. Hide the indicator with no verified session. Show a quiet static mark for an idle connection and animate it only during sustained work. Aggregate overlapping calls across sessions. When the last active call ends, return to idle. Stop immediately on disconnect. Transport heartbeats and work outside the app do not count as activity.

The mark uses three gray vertical bars in the existing [title bar](../src/features/shell/Titlebar.tsx) position. Their heights change independently after 180 ms of sustained activity. Short calls finish without a flash. No stage descriptions, action labels, routine notifications or clicks are needed. Respect reduced motion. Final visual details are deferred.

## History

Use the same static mark in [HistoryDock](../src/features/history/HistoryDock.tsx) for `source.kind === "agent"`. Hover identifies the client. Include that attribution in the row button's accessible name. The row keeps its current open and rerun actions.

Read the [stored request source](../crates/handshaker-core/src/history/mod.rs). A manual send from an agent-created collection and a manual rerun of an agent call both belong to the user. Neither changes the original attribution. Older records default to the user.

![Handshaker with an idle MCP connection in the title bar and an agent HTTP call in History](images/agent-history.png)

## Future audit view

This section reserves a design for a separate feature. No audit database, UI panel or MCP reader is required for the catalog interface.

A user could open **Agent activity** from History even after every agent disconnects. Show a profile-local timeline, newest first, filterable by client, session, action and outcome. The title bar icon remains passive. The timeline covers only operations observed by Handshaker.

| Action | Record | Destination |
| --- | --- | --- |
| Create, edit, move, delete, import or restore | One action per committed batch with affected collection IDs, safe counts by operation and the optional previous version ID | Open an accessible collection or its retained version |
| Export | Artifact creation and omission counts, without the file path or contents | Inspect metadata |
| `send_request` | One action with its outcome and the optional History reference | Open that exact History entry if retained |
| Catalog reads, previews and v1 reads | Operation name and outcome, with an authorized target ID where applicable | View metadata only |
| Denied, failed or cancelled attempt | Operation and stable outcome code, even when no History row exists | View metadata only |

The app owns this record. Use the [tool dispatch path](../src-tauri/src/agent_ipc/dispatch.rs) for tool outcomes and the collection write path for committed changes. A repeated receipt lookup never counts as a second mutation. A busy interval, UI event or delivery of a proxy reply cannot establish whether a write succeeded. A lost reply after a successful write still represents one creation. A timeout after dispatch may leave the remote result unknown. Show that uncertainty explicitly.

### Data boundary

- Allocate one internal action ID per received invocation when implementing audit. Record the time, elapsed duration, client label, session UUID, tool and terminal outcome once. Treat the client label as reported metadata. It does not grant privileges.
- Use optional `collection_ids`, `request_id`, `request_count`, `operation_id`, `version_id` and `history_call_id` only when applicable. Link to the exact stored `CallRecord.id`. Never join by timestamp, display name or the session-local IPC frame ID. Keep all audit and History identifiers out of MCP results.
- A service response such as HTTP 404 is a completed send with a service status. Distinguish it from a denied call or a local execution failure. If History fails to save, keep the send outcome and omit the link. Audit storage failure must never cause a repeated send or write.
- Keep payloads in their existing stores. The audit contains no request or response bodies, raw arguments, URLs, headers, variable values, credentials, tokens or raw diagnostics. Resolve names from current local records when available. Show an unavailable target if a collection or History entry was removed.
- Give the future audit its own bounded retention and clear action. Explain the scope of each clear action. Clearing or evicting History removes the detail link. The audit must not reconstruct deleted content. Do not infer past collection creations from current files.

### Review scenarios

1. Connect without running a tool, run a short call, then overlap two long calls from separate clients. A single icon stays quiet for the short call and animates only during sustained activity. Disconnect the clients in reverse order.
2. Compare an agent send, a manual rerun, a manual send from an agent-created collection and a legacy row. Only the original agent call carries the mark. Verify the client tooltip and accessible row label.
3. For the future audit, create one collection and send its request twice after the user grants access. Expect three actions, two distinct History links and no duplicate body storage. Clear History, delete the collection and verify that the timeline has no broken actions or recoverable payloads.
4. For the future audit, exercise denied access, cancellation, timeout, History storage failure and a lost reply after a successful write. Each action has one outcome. Only retained calls have an active History link.
