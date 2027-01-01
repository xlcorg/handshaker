# Collections

Creating a collection from the sidebar persists it. The end state that proves
this works: `[aria-label="rename-input"]` has value `New collection`, and
`$XDG_DATA_HOME/dev.handshaker.app/collections/<data-node-id>.json` is a new
envelope whose `data.name` is `New collection`. The row also expands, so the
placeholder `Empty collection` is visible under the field.

## Sub-features

- Filter the tree (`aria-label="collection-filter"`, placeholder `Filter collections…`). A non-empty raw query shows `aria-label="Clear collection filter"` inside the field, including a whitespace-only query. Clicking that button, or focusing it and pressing Space or Enter, clears the field, restores the sorted tree, hides the button, and returns focus to the filter input. Expand all and collapse all stay disabled only while the trimmed query is non-empty.
- New collection, new gRPC request, and new HTTP request from the `+` menu (`aria-label="new-item"`, then `new-collection`, `new-request`, or `new-http-request`).
- Open a collection overview (`aria-label="open-collection"`) with tabs Overview, Authorization, Variables, and `aria-label="close-overview"`.
- Collapse / expand all, sort (`aria-label="sort-collections"`), pin. The pin button is `aria-label="pin-collection"` while unpinned and `aria-label="unpin-collection"` while pinned.
- Export and import. Handshaker export is `handshaker-export`. Import also accepts Postman collection JSON (v2.0 or v2.1), environment or globals JSON, and ZIP archives, including a Postman Native Git workspace. Sidebar `aria-label="collection actions"`, the collection row menu, and Settings → Import / Export. The actions menu also opens `Version history`. `scripts/drive-transfer.py` drives the Handshaker export and import paths.
- Command palette. Ctrl+K and Ctrl+P (`paletteChords` in `src/features/catalog/paletteHotkey.ts`, physical `code` `KeyK` or `KeyP`). The dialog's screen-reader title is `Command palette`. The search placeholder is `Search collections and requests…`. Choosing a collection calls `onOpenCollection`, which opens the overview and reveals that row in the sidebar.
- Save destination from the host. The unbound Save dialog (`Save request`) pre-selects a collection with `defaultPickTarget` (`src/features/catalog/savePicker.ts`): the collection name's tokens are a prefix of the address host, env words such as `local` and `staging` dropped. The selected row is `[aria-label="save-destination"] [role="treeitem"][aria-selected="true"]`. `Recommended location` is a different chip: `suggestSaveTarget` names a folder after the service (`test.Echo` → folder `Echo`) and its button is `Add`.

## How to get to it (user POV)

The sidebar is the left column under the titlebar, headed `COLLECTIONS`. On a
fresh profile the only row is `My Collection` and the main pane says there is
no active request. The `+` button at the top of the sidebar opens `New request`,
`New HTTP request`, and `New collection`. Choosing `New collection` inserts a
row already in rename, named `New collection`.

## Driving it with Tauri WebDriver

```sh
.cursor/skills/control-app/scripts/drive-collections.sh
```

The same steps by hand, against the session `launch.sh` started:

```sh
.cursor/skills/control-app/scripts/hsdrv.py screenshot collections-before
.cursor/skills/control-app/scripts/hsdrv.py click "[aria-label='new-item']"
.cursor/skills/control-app/scripts/hsdrv.py click "[aria-label='new-collection']"
.cursor/skills/control-app/scripts/hsdrv.py screenshot collections-renaming
.cursor/skills/control-app/scripts/hsdrv.py eval 'const i=document.querySelector("[aria-label=rename-input]"); return i?i.value:""'
```

`collections-before.png` is the idle sidebar. `collections-renaming.png` is the new row in the rename field.

Filter clear, after the idle sidebar is showing:

```sh
.cursor/skills/control-app/scripts/hsdrv.py eval 'const el=document.querySelector("[aria-label=collection-filter]"); const set=Object.getOwnPropertyDescriptor(HTMLInputElement.prototype,"value").set; set.call(el,"My"); el.dispatchEvent(new Event("input",{bubbles:true})); return el.value'
.cursor/skills/control-app/scripts/hsdrv.py screenshot filter-clear-visible
.cursor/skills/control-app/scripts/hsdrv.py click "[aria-label='Clear collection filter']"
.cursor/skills/control-app/scripts/hsdrv.py eval 'const f=document.querySelector("[aria-label=collection-filter]"); return {value:f.value, focused:document.activeElement===f, clear:!!document.querySelector("[aria-label=\"Clear collection filter\"]")}'
.cursor/skills/control-app/scripts/hsdrv.py screenshot filter-cleared-focus
```

The first screenshot shows the clear button inside the field. After the click the value is empty, the clear button is gone, and the filter input is focused.

`drive-collections.sh` then reads `data-node-id` on the rename row and opens
`collections/<id>.json` under the run's data dir.

A new request draft, instead of a collection:

```sh
.cursor/skills/control-app/scripts/hsdrv.py click "[aria-label='new-item']"
.cursor/skills/control-app/scripts/hsdrv.py click "[aria-label='new-request']"
.cursor/skills/control-app/scripts/hsdrv.py screenshot collections-new-request
```

The main pane then shows `[aria-label="draft-address"]` (placeholder
`host:port`) and a `Save` button (`aria-label="Save"`). The address bar Send
button reads `▶ Send` and stays disabled until a method is chosen.

Export and import:

```sh
python3 .cursor/skills/control-app/scripts/drive-transfer.py
```

`drive-transfer.py` starts and stops `scripts/http-echo.py`. It does not start the gRPC echo server.

The Round trip fixture's collection auth is OAuth2 client-credentials. An HTTP item stored as `{ "kind": "none" }` inherits that scheme (see [HTTP request](http.md)): POST, PATCH, DELETE, HEAD, and OPTIONS arrive as `authorization: Bearer tok-echo-client`. GET stores its own Bearer `env_var` (`HS_BEARER`). PUT stores its own API key and sends no `authorization`. The fixture does not use request `{ "kind": "off" }`.

Handshaker export is an envelope written by `persist`. `schema_version` is 1.
`data.kind` is `handshaker-export`. `data.collections` and `data.environments`
follow. Import also accepts Postman collections, environments, globals, and ZIP
archives. The file picker filter is `Handshaker or Postman exports` with
extensions `json` and `zip`. A Postman selection opens `Import from Postman?`
instead of `Import collections?`. Insomnia, OpenAPI, HAR, and cURL are not
import paths.

| Entry | What the file contains |
| --- | --- |
| Sidebar `aria-label="collection actions"`, then `aria-label="export"` | Every collection and every environment. Default name `handshaker-export.json`. |
| Collection row `aria-label="More options"`, then menuitem `Export` | That collection. `environments` is `[]`. Default name is the collection name plus `.json`. The More options button is `opacity-0` until hover. WebDriver can still click it. The collection row's button is the following sibling of `div[data-node-id="<id>"]`. |
| Settings rail button `Import / Export`, then `Export` | Same bytes as the sidebar all-export. |
| Sidebar `aria-label="import"` | Opens the file, then `Import collections?` for a Handshaker export or `Import from Postman?` for Postman files. |
| Settings `Import` | Same confirm dialog. |
| Sidebar `aria-label="collection actions"`, then menuitem `Version history` | Opens the catalog version dialog titled `Version history`. |

The native save and open dialogs are GTK windows. WebDriver does not see them.
`drive-transfer.py` proves `app_version` travels as `ipc://localhost/app_version`,
then wraps `window.fetch` so only `plugin:dialog` save and open return a path.
`bundle_export`, `bundle_import_inspect`, and `bundle_import_apply` stay real.
The confirm dialog, the toasts, and the catalog reload stay real.

Confirm title is `Import collections?`. Buttons are `Cancel` and `Import`.
The body starts `N collections and M environments will be imported.` When ids or
environment names already exist it adds `K already exist and will be updated.`,
or `1 already exists and will be updated.` when that count is 1. It always
continues `Matching items are updated. Items only on this machine are kept. Nothing is deleted.`
Export toast is `Exported`. Import
toast is `Imported — A added, U updated`. The toaster duration is 1500ms.
Mark existing `[data-sonner-toast]` nodes before the click, or the next wait
sees a toast that already expired.

A clean load with no collection files seeds `My Collection` before the import
appears, so the sidebar shows that row plus the imported names. Display sort
defaults to alpha. Item order inside a collection is the array order in the file.

Corrupt JSON toasts `Invalid JSON at line N, column M.` and does not write.
Kind `other` and `schema_version` 2 both toast
`This Handshaker export is invalid or requires a newer version of Handshaker.`

Same collection name with a new id is kept as a second row. Same collection
id merges. Collection settings (name, auth, variables, TLS, links) come from
the file. Items merge by id. A matching request or folder takes the file's
fields and stays where it already sits. A request or folder that exists only
locally stays in that slot. A new id from the file is appended under the
parent it has in the file. Environments merge by name. Imported keys replace
local keys. A color on the import replaces the local color. An import with
no color leaves the local color. New environments are appended. The active
environment is unchanged. Nothing outside the file is removed, and nothing
that exists only locally is removed either.

`scripts/drive-reimport-merge.py` exports a collection, adds a request in the
window, edits one request in the file, and re-imports. The local request, the
edited request, and the new file request are all present afterward.

Command palette, after at least one collection exists. The chord matches
physical `code`, so a `KeyboardEvent` needs `code: "KeyK"` (a `key` of `k`
alone does not match):

```sh
.cursor/skills/control-app/scripts/hsdrv.py click "[aria-label='collapse all']"
.cursor/skills/control-app/scripts/hsdrv.py eval 'window.dispatchEvent(new KeyboardEvent("keydown",{key:"k",code:"KeyK",ctrlKey:true,bubbles:true,cancelable:true})); return document.querySelector("input[placeholder=\"Search collections and requests…\"]")!==null'
```

Type a collection name into that input with the native value setter and an
`input` event, then click `[data-slot="command-item"]` whose text is the
collection. The overview opens, and the sidebar row is
`[data-node-id="<id>"][data-active="true"]`. Escape closes the palette
without opening anything.

To limit search to a collection, highlight its match and press Tab. The
placeholder changes to `Search methods in <name>…`. With the scoped query
empty, press Backspace to return to the full search.

Version history. Open `aria-label="collection actions"`, then the menuitem
`Version history`. The dialog title is `Version history`. A catalog with no
saved versions shows `No versions yet. Save the current state or make a structural change to start the history.`
Escape closes it.

Save destination. Create a collection and rename it to `billing` (set the
rename field, then blur). New request, address `billing.example:50051`, pick
any reflected method or leave the method empty — the host match does not need
a method. Click `aria-label="Save"`. The dialog title is `Save request`. The
selected destination is:

```sh
.cursor/skills/control-app/scripts/hsdrv.py eval 'const row=document.querySelector("[aria-label=save-destination] [role=treeitem][aria-selected=true]"); return row?row.innerText:""'
```

That text contains `billing` and not only `My Collection`. With a method
selected, the dialog also shows `Recommended location` and an `Add` button
for the service folder (`Echo` when the method is `test.Echo/Send`). Host
match and that folder chip are independent.

## Gotchas

- A fresh profile with no collection files seeds `My Collection` on the first
  catalog load (`useCatalogTree` → `catalogInitialize`). A successful create on
  that profile is a second file. Deleting the last collection leaves the
  catalog empty, and a later reload does not seed `My Collection` again.
- The new row is focused in `[aria-label="rename-input"]`. Blur with the same
  text cancels edit mode and keeps the name. Blur with different text renames
  it. Read the input before clicking anywhere else.
- While that input is up, the row has no `open-collection` button. The
  persisted `expanded` flag is still false; the tree opens the row only
  because it is being edited, which is why `Empty collection` shows.
- Import and export call the native file dialog (`@tauri-apps/plugin-dialog`).
  Drive them with `drive-transfer.py`, which stubs only that dialog. Create,
  rename, and filter stay in the page and do not need the stub.
- Collection JSON is one file per id under `collections/`. Sort order and the
  active request live in `ui-state.json` next to that directory, not in the
  collection file.
- The sidebar seeds which rows are open once, on the first non-empty tree.
  An import that arrives later leaves those rows collapsed. A folder whose
  file says `expanded: true` can still be closed in the window. Click
  `toggle-collection` and `toggle-folder` until the chevrons are open.
  `drive-transfer.py` does that in a loop.
