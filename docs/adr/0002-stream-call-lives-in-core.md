---
status: accepted
date: 2026-09-26
---

# Core owns streaming calls and IPC uses one channel per call

## Context

Server-streaming, client-streaming and bidirectional RPCs add a long-lived
object to Send. A call stays open until the server finishes or the user
cancels it. It supports Send message, Half-close and Cancel. Its stream store
keeps all raw inbound and outbound messages without a size limit, as decided
in [ticket 08](../archive/2026-10-04-streaming-rpcs/issues/08-inbound-buffer-and-metadata-model.md).
The frontend needs to receive messages as they arrive.

We considered three questions together.

1. **Who owns an open call?** Should it live in core or in Tauri's `AppState`?
2. **How should events reach the frontend?** Should we use global Tauri events,
   a per-call `tauri::ipc::Channel` or a command that stays pending until the
   stream ends?
3. **What should the open command return?** Should it report the outcome of
   the entire call or just whether the call opened?

[ADR-0001](0001-send-resolves-in-core.md) established the precedent. Core owns
the entire resolution pipeline and IPC acts as an adapter.

## Decision

- **Core owns the call.** `Sender::open_stream` shares the unary Send path for
  resolution, built-in expansion, authentication and activation. It returns a
  `StreamCall` handle. The handle sends control messages over channels to a
  Tokio task that `open_stream` spawns to run the call. Core also owns the
  stream store and the `StreamRegistry` that maps each `request_id` to a
  `StreamCall`. `AppState` holds an `Arc` to the registry. The `stream_*`
  commands are thin adapters.
- **Core enforces phase deadlines.** The first phase runs from Open until
  the connection is established. The second runs from Half-close until the
  stream starts. Only core observes the events that delimit these phases.
  The IPC layer races the operation against cancellation alone.
- **Each call has one `Channel<StreamEventIpc>`.** Events form a tagged union
  with variants `Opened / Headers / Message / End / Fault`. A callback with the
  same signature as the one accepted by `Channel::new` carries the channel
  into the core task.
- **The open command resolves at `Opened` (“return-at-Opened”).** `Ok` means
  the call is open. Only failures before opening return `Err`. All subsequent
  events travel over the channel. The terminal event is `End` for a server
  status or `Fault` for client-side termination after opening. Cancel is a
  control operation. The `grpc_cancel` command checks the unary registry
  first, then the stream registry. It emits no Cancel event.

## Alternatives considered

- **Keep the stream registry in `AppState` and only `open_stream` in core.**
  This would separate the store, which needs core's descriptors and decoding
  logic, from its owner in IPC. Ticket 08 makes the store's lifetime a domain
  rule. Placing ownership in the adapter risks the same divergence that
  motivated ADR-0001.
- **Use global Tauri events.** Tauri's documentation advises against events
  for ordered, high-throughput delivery. Global event names require filtering
  by `request_id` and introduce races around `unlisten`. A channel preserves
  order and unregisters automatically for each invocation.
- **Keep the command pending until End or Cancel.** The recommendation in
  [research ticket 05](../archive/2026-10-04-streaming-rpcs/issues/05-tauri-progressive-ipc-facts.md)
  assumed there was no task registry, so dropping the command future was the
  only way to cancel. With the registry in core, dropping that future leaves
  the network call running. Returning the outcome from the command would
  duplicate the channel. The command reports whether the call opened. The
  channel reports what happened afterwards.
- **Expose separate `server_streaming_dynamic` and `streaming_dynamic`
  transport operations.** Both use the same wire protocol. Core can implement
  `server_streaming` by feeding a single message through `once` into
  `streaming`. The method kind determines how core supplies outbound messages.

## Consequences

- Streaming and unary calls share a single Send pipeline in core.
  Both `open_stream` and unary `send` use the same resolution, built-in
  expansion, authentication and activation steps.
- Unary timeouts stay in IPC. Core enforces streaming deadlines. The
  difference is deliberate. Modeling unary calls as streams is out of scope.
- Stream cancellation goes through the handle. The shared `grpc_cancel`
  command routes cancellation to the appropriate registry without relying on
  `Notify` or dropping a future to stop a stream.
- The frontend keeps only metadata and previews. Commands on the stream
  store retrieve message bodies, assemble files and save data. The frontend
  must retain the store while any step references its `request_id` and call
  `stream_release` when the last reference goes away.
- Revisit this decision before adding a stream registry to `AppState` or
  returning the final stream result from the open command.
