# Unary call

A unary Send against the in-repo echo server returns a Pong. The end state
that proves this works: the response header shows `OK` plus an elapsed time
(`src/features/response/RespMeta.tsx`), and the body text contains the
`echoed` field. For `Ping.id` of `hi`, the server sets `echoed` to `echo: hi`.

## Sub-features

- Address field (`aria-label="draft-address"`, placeholder `host:port`) with `{{var}}` highlighting.
- TLS lock (`aria-label="TLS inherit"` on a new draft, then `TLS on` / `TLS off` as it cycles).
- Method picker. Closed label is `Select a method`. Search placeholder is `Find service.method…`.
- Request / Metadata / Auth / Settings tabs. Request contains the body editor. Settings shows `Allow in MCP`. A draft must be saved before the switch becomes available. [MCP access](mcp-server.md#verify-the-desktop) also requires the profile and environment grants.
- `▶ Send` (disabled while the method is empty). Ctrl+Enter and Ctrl+R send while the call panel is open. The body editor uses the same chords when it has focus.
- Response tabs Body, Trailers, Headers, Contract. Catalog and both schemas come from one `grpcContractRead` (`useContractRead`). Idle body copy is `Awaiting first call`. The idle meta line reads `No response yet`. It disappears during the send. After 250 ms the tab strip shows progress. A successful response shows `OK`, elapsed time and size.

## How to get to it (user POV)

Start the echo server in another terminal:

```sh
cargo run -p handshaker-core --example echo_server -- --port 50051
```

It listens on `127.0.0.1:50051` with reflection. Service `test.Echo`, unary
method `Send` (`Ping { id }` → `Pong { id, echoed }`). TLS stays off.

In the window: sidebar `+` → `New request`. Type `127.0.0.1:50051` in the
address. Open the method dropdown (the control that says `Select a method`),
wait until `Echo` / `Send` appears, click `Send`. The `▶ Send` button enables.
Click it. The right-hand pane leaves `Awaiting first call` and shows `OK`.

## Driving it with Tauri WebDriver

```sh
.cursor/skills/control-app/scripts/hsdrv.py screenshot unary-before
.cursor/skills/control-app/scripts/hsdrv.py click "[aria-label='new-item']"
.cursor/skills/control-app/scripts/hsdrv.py click "[aria-label='new-request']"
.cursor/skills/control-app/scripts/hsdrv.py screenshot unary-draft
.cursor/skills/control-app/scripts/hsdrv.py click "[aria-label='draft-address']"
```

The address input is `VarHighlightInput`. Set it with a native value setter
and an `input` event. That event calls `onChange` and commits the address.
`blur` only clears the suggestion list.

```sh
.cursor/skills/control-app/scripts/hsdrv.py eval 'const el=document.querySelector("[aria-label=draft-address]"); const proto=Object.getPrototypeOf(el); const set=Object.getOwnPropertyDescriptor(proto,"value").set; set.call(el,"127.0.0.1:50051"); el.dispatchEvent(new Event("input",{bubbles:true})); return el.value'
.cursor/skills/control-app/scripts/hsdrv.py screenshot unary-address
```

Open the picker by clicking the button whose text is `Select a method`:

```sh
.cursor/skills/control-app/scripts/hsdrv.py click "xpath=//button[contains(.,\"Select a method\")]"
```

Reflection status is the footer of that menu (`aria-label="Refresh server reflection"` while idle, `aria-label="Cancel server reflection"` while a probe is in flight). When the row exists:

```sh
.cursor/skills/control-app/scripts/hsdrv.py click "xpath=//button[contains(@class,\"mp-mrow\")][.//span[contains(@class,\"mp-mname\") and text()=\"Send\"]]"
.cursor/skills/control-app/scripts/hsdrv.py screenshot unary-method
.cursor/skills/control-app/scripts/hsdrv.py click "xpath=//button[contains(.,\"▶ Send\")]"
```

The second click is the address-bar button whose label is `▶ Send`. Afterwards:

```sh
.cursor/skills/control-app/scripts/hsdrv.py eval 'return document.body.innerText.includes("OK") && document.body.innerText.includes("echoed")'
.cursor/skills/control-app/scripts/hsdrv.py screenshot unary-result
```

That last expression is the check for this feature. Run the echo server
yourself in its own tmux session and stop that session by the pid you
started. Do not kill it by process name from cleanup; cleanup only knows the
Handshaker session.

## Gotchas

- `▶ Send` is `disabled` until `step.method` is non-empty. Clicking it early does nothing.
- A new draft's TLS state is inherit, and a new collection's `default_tls` is false, so inherit already means plaintext. An unbound draft has no collection, and inherit is plaintext there too. `nextTlsState` cycles inherit → on → off → inherit. On will try TLS against the echo server and fail.
- A new draft's body is `{}`. Picking a method while that body is still pristine replaces it with `{\n}` so field hints can render. `test.Echo/Send` then echoes an empty id (`echo: ` with nothing after the space). `echo: hi` requires a body whose `id` is `hi`. Either body still returns `OK` and an `echoed` field.
- The method list is empty until reflection returns. The picker footer is the status, not a second address-bar button.
- Server-streaming `ServerStream` still uses `▶ Send`. `▶ Open` is only for client-streaming and bidi. Those are the streaming feature.
- The Send button's tooltip is a portal; the visible label is `▶ Send`. Match that label. A button whose text merely contains `Send` is also the method picker once the chosen method is `Send`, and clicking it reopens the list.
