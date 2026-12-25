---
name: control-app
description: >-
  Drive the Handshaker desktop gRPC client (Tauri window, Linux WebKitGTK
  via tauri-driver). Use when checking that the real window starts, or when
  verifying collections, collection export and import (Handshaker or
  Postman), catalog version history, a unary call, environments, a
  streaming RPC, settings, the Ctrl+Tab recent switcher, call history,
  an HTTP request and its auth (inherit, an override, Basic, or explicit
  none), a saved-method change, the command palette, or OAuth Get token
  against the running app. Also drives the handshaker-mcp stdio
  server (tools/list, allowlisted send, redaction, live reload) without
  opening the window. Verify connection, activity and History attribution in the live window with drive-agent.py.
---

# control-app

Handshaker's user-facing surface is the Tauri desktop window (React inside the
web view). The frontend never calls gRPC itself; buttons go through Tauri IPC
into `handshaker-core`. Vitest (`pnpm test`) renders components in jsdom and
does not open this window. Drive the window with Tauri's WebDriver:
`tauri-driver` 2.0.5 in front of `/usr/bin/WebKitWebDriver`.

This path was run on Linux (WebKitGTK 2.52, `DISPLAY=:1`). The repo README
still lists macOS and Windows as the product hosts. Do not invent a driver
binary for those hosts from this file. The documented interactive loop on
every host is `pnpm tauri:dev` (Vite on `http://localhost:1420`,
`strictPort: true` in `vite.config.ts`). That loop is not the drive harness:
`tauri-driver` has to spawn the binary itself, and a second `tauri dev`
cannot bind 1420 while the first holds it.

Two debug binaries can run side by side. Each `launch.sh` picks its own
WebDriver ports (starting at 4444/4445), its own tmux session, and its own
`XDG_DATA_HOME`. The app identifier is `dev.handshaker.app`
(`src-tauri/tauri.conf.json`), so the files land in
`$XDG_DATA_HOME/dev.handshaker.app/`. Two launches were observed at once,
each with its own `collections/*.json`. Sharing the default
`~/.local/share/dev.handshaker.app` makes them race on those files.

## Launch

Build once, from the repo root:

```sh
pnpm install
pnpm build          # writes dist/; the binary loads it at tauri://localhost
cargo build -p handshaker
```

The binary is `target/debug/handshaker` (workspace `target/`, not
`src-tauri/target/`). Compiling on Linux needs WebKitGTK 4.1 dev libraries.
Driving needs the `webkit2gtk-driver` package (`/usr/bin/WebKitWebDriver`) and
`tauri-driver`:

```sh
cargo install tauri-driver --locked --version 2.0.5
```

Set `DISPLAY` to the test X server. On a headless Linux machine, keep Xvfb
running on a free display for the whole session. For example, start
`Xvfb :94 -screen 0 1600x1000x24 -nolisten tcp` in a separate terminal and
export `DISPLAY=:94` in the shell that runs the commands below. Stop that
Xvfb process after cleanup.

Start the window. The launcher waits for both driver ports before it asks
for a WebDriver session.

```sh
.cursor/skills/control-app/scripts/launch.sh
```

The script exports `WEBKIT_DISABLE_COMPOSITING_MODE=1`, `GDK_BACKEND=x11`,
and `LIBGL_ALWAYS_SOFTWARE=1`, puts `node_modules/.bin` on `PATH`, and points
`XDG_DATA_HOME`, `XDG_CONFIG_HOME`, and `XDG_CACHE_HOME` at the run directory.
`hsdrv.py launch` starts `tauri-driver` with an explicit tmux `env` prefix.
That prefix does not inherit the parent shell. It forwards `HS_BEARER` and
`HS_APIKEY` when those names are set, plus any extra names listed in
comma-separated `HANDSHAKER_FORWARD_ENV`. Bearer and API key auth read those
OS variables inside the app process (`std::env::var`). Export them on the
`launch.sh` command line:

```sh
HS_BEARER=BearerSecret HS_APIKEY=KeySecret \
  .cursor/skills/control-app/scripts/launch.sh
```
A debug build runs `prettier --write` on startup (`src-tauri/src/lib.rs`,
`#[cfg(debug_assertions)]`). If `prettier` is not on `PATH`, that export
panics before the window exists. The same export overwrites the tracked file
`src/ipc/bindings.ts`. Launch snapshots it first.

Readiness is a stdout line:

```text
ready run=/tmp/handshaker-verify/<stamp>-<pid> session=<id> data=... title=Handshaker filter=yes splash=no
```

That line is printed only after the WebDriver title is `Handshaker`, the URL
is `tauri://localhost`, `#splash` is gone, and
`[aria-label="collection-filter"]` is in the DOM. A fresh data directory also
seeds a collection named `My Collection`
(`src/features/catalog/useCatalogTree.ts`) and the main pane reads
`No active request — pick a method in the sidebar.` After that seed, deleting
the last collection leaves the catalog empty; see
[Version history](features/version-history.md).

The latest run is symlinked from `/tmp/handshaker-verify/current`. Point
`HANDSHAKER_VERIFY_RUN` at a run directory to target an older one.

Teardown is the Cleanup section. Run `cleanup.sh` when the drive is finished.
It does not run on success by itself.

## Doctor

With the launch still up:

```sh
.cursor/skills/control-app/scripts/doctor.sh
```

Read-only. It reads the WebDriver title and URL and evaluates a script that
reports whether `#splash` and the collection filter exist, plus
`document.body.innerText`. It clicks nothing and writes nothing. It passes
when the title is `Handshaker`, the URL starts with `tauri://`, the splash
node is gone, the filter is present, the sidebar text contains `COLLECTIONS`,
and the corner badge contains `v` plus `package.json`'s `version`. The last
line is `ok`.

The badge check reads the full `document.body.innerText`. The readiness
excerpt is only the first 1200 characters, and a long HTTP response body
pushes the fixed badge past that slice. `COLLECTIONS` may match either the
excerpt or the full text. The sidebar heading is CSS-uppercase, so the text
is `COLLECTIONS`.

## Drive

Helpers speak W3C WebDriver to the recorded session. Prefer CSS selectors and
ARIA labels. `xpath=` is the prefix when the control has no label (the env
pill, a method row).

```sh
.cursor/skills/control-app/scripts/hsdrv.py click "[aria-label='Settings']"
.cursor/skills/control-app/scripts/hsdrv.py eval 'return document.body.innerText'
.cursor/skills/control-app/scripts/hsdrv.py text
.cursor/skills/control-app/scripts/hsdrv.py click "xpath=//button[contains(@class,'mp-mrow')][.//span[contains(@class,'mp-mname') and text()='Send']]"
```

Check the sidebar’s New collection action in the current window.

```sh
.cursor/skills/control-app/scripts/drive-collections.sh
```

It clicks `[aria-label="new-item"]`, then `[aria-label="new-collection"]`,
waits until `[aria-label="rename-input"]` has value `New collection`, and
checks that `$XDG_DATA_HOME/dev.handshaker.app/collections/<id>.json` is a new
file whose `data.name` is `New collection`. The id comes from the row's
`data-node-id`. Per-feature steps for the other surfaces are under
`features/`.

Collection export and import, including a send from the imported collection,
has a separate script. It launches its own window and updates the current
run link. See [Collections](features/collections.md) for the Handshaker
bundle, Postman import, and merge steps.

```sh
python3 .cursor/skills/control-app/scripts/drive-transfer.py
```

## Evidence

`drive-collections.sh` writes into the run's `evidence/` directory (printed
as `evidence: /tmp/handshaker-verify/<run>/evidence`):

- `collections-new.png` — window after the create click
- `collections-dom.txt` — `innerText` at that moment
- `new-collection.json` — copy of the file the app wrote
- `result.json` — rename-input value, collection id, and the live path

The live file stays in the run's data dir. That write is the real collection
store (`crates/handshaker-core/src/collections/file_store.rs`), not a mock.
Do not point the app at a stand-in IPC layer. The echo server used by the
unary and streaming notes is the real example binary, and only when that
feature is the one being driven.

WebDriver captures screenshots by default. If `GET /screenshot` times out
under Xvfb, run `doctor.sh` first. On a healthy window you can export
`HANDSHAKER_SCREENSHOT=x11` in the shell running the drives. This mode needs
`xdotool` and ImageMagick’s `import` on the same display. It requires a
single visible Handshaker window matching the recorded executable and PID.
We verified this path on Debian with WebKitGTK 2.50.6. Collection checks
save the DOM and collection file before attempting the screenshot.

Save the window at any step. `<name>` is one file name. A missing `.png`
suffix is added. The PNG lands in that run's `evidence/` directory, and
Cleanup leaves the directory in place.

```sh
.cursor/skills/control-app/scripts/hsdrv.py screenshot <name>
```

## Cleanup

```sh
.cursor/skills/control-app/scripts/cleanup.sh
```

Reads `session.json` for that run and:

1. `DELETE`s that WebDriver session (this is what quits the window).
2. Signals the recorded `appPids` and `driverPid` only, and only when
   `/proc/<pid>/cmdline` still contains the binary path or `tauri-driver`.
   A recycled pid is skipped.
3. `tmux kill-session` for the session name this launch created.
4. Copies `src/ipc/bindings.ts` back from the pre-launch snapshot when the
   file was clean in git before launch. If it was already dirty, it is left
   alone.

It does not delete the run directory. Evidence stays under
`/tmp/handshaker-verify/<run>/evidence`. If a drive fails, run cleanup before
the next launch so the recorded processes are released; anything already
written under `evidence/` remains.

## MCP server

See [the MCP feature map](features/mcp-server.md). Test the compiled stdio
proxy on a temporary profile with Handshaker closed.

```sh
.cursor/skills/control-app/scripts/drive-mcp.py doctor
```

For the full check, install the Tauri build dependencies and run the proxy
against the app's IPC server. Neither check opens a window.

```sh
.cursor/skills/control-app/scripts/drive-mcp.py drive
```

Both commands print an evidence path and end with `ok` on success. The
Unix link `/tmp/handshaker-verify/mcp-current` points to the run when using
the default temporary directory. The harness owns its child processes.
The compatibility command `cleanup` leaves evidence in place.

### Live agent in the desktop window

Use the existing healthy launcher session with no other MCP client. Follow
[the loopback fixture steps](features/mcp-server.md#verify-the-desktop) to set
up `staging` and `Agent probe` before running the drive.

```sh
cargo build --locked -p handshaker-mcp
.cursor/skills/control-app/scripts/drive-agent.py
```

The helper runs doctor, binds a temporary loopback HTTP server, starts the
stdio proxy and observes the title bar and History through WebDriver. Expect
one agent send and one manual rerun. It closes the proxy and its HTTP server.
The app stays open for the next check. Use `cleanup.sh` after the last drive.

## Helpers

| Script | Invocation |
| --- | --- |
| `scripts/launch.sh` | `.cursor/skills/control-app/scripts/launch.sh` |
| `scripts/doctor.sh` | `.cursor/skills/control-app/scripts/doctor.sh` |
| `scripts/drive-collections.sh` | `.cursor/skills/control-app/scripts/drive-collections.sh` |
| `scripts/cleanup.sh` | `.cursor/skills/control-app/scripts/cleanup.sh` |
| `scripts/hsdrv.py` | `.cursor/skills/control-app/scripts/hsdrv.py click "<selector>"` |
| `scripts/hsdrv.py` | `.cursor/skills/control-app/scripts/hsdrv.py eval '<javascript that returns a value>'` |
| `scripts/hsdrv.py` | `.cursor/skills/control-app/scripts/hsdrv.py text` |
| `scripts/hsdrv.py` | `.cursor/skills/control-app/scripts/hsdrv.py screenshot <name>` |
| `scripts/http-echo.py` | `.cursor/skills/control-app/scripts/http-echo.py` |
| `scripts/drive-http.py` | `.cursor/skills/control-app/scripts/drive-http.py` |
| `scripts/drive-transfer.py` | `python3 .cursor/skills/control-app/scripts/drive-transfer.py` |
| `scripts/drive-reimport-merge.py` | `python3 .cursor/skills/control-app/scripts/drive-reimport-merge.py` |
| `scripts/drive-agent.py` | `.cursor/skills/control-app/scripts/drive-agent.py` |
| `scripts/drive-mcp.py` | `.cursor/skills/control-app/scripts/drive-mcp.py doctor` |
| `scripts/drive-mcp.py` | `.cursor/skills/control-app/scripts/drive-mcp.py drive` |
| `scripts/drive-mcp.py` | `.cursor/skills/control-app/scripts/drive-mcp.py cleanup` |

The shell scripts call `hsdrv.py`. `http-echo.py` is the local HTTP echo used by
`features/http.md` and by `drive-transfer.py`. `drive-http.py` assumes `launch.sh` (with `HS_BEARER` and
`HS_APIKEY` exported) and `doctor.sh` already succeeded and that the echo is
already listening. It copies each screenshot into the run's `evidence/`
directory and to `/opt/cursor/artifacts/`. `drive-transfer.py` does its own
launch, doctor, and cleanup, and copies the same way.
`drive-reimport-merge.py` loads that script and does the same for the
re-import merge in `features/collections.md`. `drive-mcp.py` runs the Rust verification suites against the compiled proxy. `doctor`, `drive`, and
`cleanup` are its subcommands.
