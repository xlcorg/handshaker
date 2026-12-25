# Version history

Catalog version history is one timeline for every collection in the profile.
The end state that proves this works: the collections `⋯` menu opens a dialog
named `Version history`, a structural change adds a `Created collection` row,
and switching to an earlier row restores that catalog in the sidebar.

Call history is a different dock. See [Call history](call-history.md).

## Sub-features

- Entry point. Sidebar `aria-label="collection actions"`, then the menuitem
  whose text is `Version history` (`messages.catalog.versions.title` in
  `src/lib/messages.ts`). The item has no aria-label. The same menu lists
  `Export` and `Import`. A collection row `More options` menu does not list
  Version history (`src/features/catalog/SidebarShell.tsx`). The entry stays
  available when the catalog is empty.
- List dialog. Title `Version history`. Description
  `One history for all collections. Choose a version to review the changes.`
  Footer `Local versions can expire, including named versions.` Buttons
  `Save version` and, once a row exists, `Clear history`.
- Fresh profile. Seeding `My Collection` writes `Initial state` and a current
  `Created collection` row. Creating another collection adds another
  `Created collection` row and marks it `Current`.
- Save version. `Save version` opens a page with input
  `aria-label="Version name (optional)"`. Submitting writes a named row and
  the toast `Version saved`.
- Preview. A non-current row opens `Review changes`. The hint is
  `Switch all collections together. Your edits stay with the version you leave.`
  Confirm with `Switch version`. Success toast is `Switched catalog version`.
  Switching does not add a timeline row. The abandoned continuation stays
  listed as `Other branch`.
- Delete. Deleting a collection asks `Delete collection?` with
  `To undo this deletion, switch all collections to an earlier version from Version history.`
  After the last collection is deleted, the sidebar stays empty across a
  reload. Version history can switch that empty catalog back.
- Working edits. A field edit does not add a row. The current row can show
  `With edits`. Opening that current row offers `Reset to saved version`.
- Recovery copies. Agent and older backups sit under `Recovery copies`.
  Restoring one uses `Restore copy` and warns that the backup covers only
  the listed collections.

Storage lives under `$XDG_DATA_HOME/dev.handshaker.app/agent-catalog/`:
`history.json` plus `versions/`. Collection files may also carry
`catalog_stamps` after a catalog commit
(`crates/handshaker-core/src/catalog/storage.rs`).

## How to get to it (user POV)

On a fresh profile the sidebar already shows `My Collection`. Open the `⋯`
button at the right of the `COLLECTIONS` header and choose `Version history`.
The dialog lists `Initial state` and the current `Created collection`. Create
another collection, reopen the dialog, choose the earlier `My Collection`
row, read the preview, and press `Switch version`. The extra collection
leaves the sidebar. `Save version` names the catalog you are on.

## Driving it with Tauri WebDriver

Launch a fresh session, then:

```sh
.cursor/skills/control-app/scripts/hsdrv.py click "[aria-label='collection actions']"
.cursor/skills/control-app/scripts/hsdrv.py eval 'return [...document.querySelectorAll("[role=menuitem]")].map(e=>e.innerText.trim())'
.cursor/skills/control-app/scripts/hsdrv.py click "xpath=//*[@role='menuitem'][normalize-space()='Version history']"
.cursor/skills/control-app/scripts/hsdrv.py eval 'const d=document.querySelector("[role=dialog]"); return d?d.innerText:null'
.cursor/skills/control-app/scripts/hsdrv.py screenshot version-history-open
```

The menuitem list is `Export`, `Import`, `Version history`. The dialog text
contains `Version history`, `Initial state`, `Created collection`, and
`My Collection`.

Create a second collection with the steps in [Collections](collections.md),
reopen Version history, and click the earlier `Created collection` row that
names `My Collection` and is not `Current`:

```sh
.cursor/skills/control-app/scripts/hsdrv.py eval 'const rows=[...document.querySelectorAll("[role=dialog] button")]; const row=rows.find(b=>b.innerText.includes("My Collection") && b.innerText.includes("Created collection") && !b.innerText.includes("Current")); if(!row) return rows.map(r=>r.innerText); row.click(); return row.innerText'
.cursor/skills/control-app/scripts/hsdrv.py screenshot version-history-preview
.cursor/skills/control-app/scripts/hsdrv.py click "xpath=//div[@role='dialog']//button[normalize-space()='Switch version']"
.cursor/skills/control-app/scripts/hsdrv.py eval 'return [...document.querySelectorAll("[data-node-id]")].map(e=>e.innerText.trim())'
.cursor/skills/control-app/scripts/hsdrv.py screenshot version-history-switched
```

Done when the preview named the removed collection, the toast is
`Switched catalog version`, and the sidebar is only `My Collection`.

Save a named version on the list page:

```sh
.cursor/skills/control-app/scripts/hsdrv.py click "xpath=//div[@role='dialog']//button[contains(.,'Save version')]"
.cursor/skills/control-app/scripts/hsdrv.py eval 'const el=document.querySelector("[aria-label=\"Version name (optional)\"]"); const set=Object.getOwnPropertyDescriptor(HTMLInputElement.prototype,"value").set; set.call(el,"Checkpoint"); el.dispatchEvent(new Event("input",{bubbles:true})); return el.value'
.cursor/skills/control-app/scripts/hsdrv.py click "xpath=//div[@role='dialog']//button[@type='submit' and normalize-space()='Save version']"
.cursor/skills/control-app/scripts/hsdrv.py screenshot version-history-saved
```

The current row then reads `Checkpoint`.

## Gotchas

- Version history is a dialog (`role="dialog"`), not the History dock.
- The menu item has no aria-label. Match the visible text `Version history`.
- The current row without working edits is disabled. Click an earlier row to
  preview a switch.
- Switching away and creating a collection starts a new continuation. The
  previous continuation stays visible as `Other branch`.
- A fresh profile seeds `My Collection` only before catalog history exists
  (`catalog_initialize` in `src-tauri/src/commands/collection.rs`). After the
  last collection is deleted, a reload leaves the sidebar empty. Restore it
  from Version history.
- Escape and the dialog Close control dismiss the list. `Clear history` asks
  `Clear version history?` and leaves the live collections in place.
- Native file dialogs are unrelated. Version history stays in the page.
