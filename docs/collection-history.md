# Collection version history

Desktop version history · December 13, 2026 · [Current MCP behavior](agent-collections.md#saving-a-previous-version-is-automatic)

**Save the collection just before its structure changes.** An automatic version answers “What did this collection look like before that action?” The current collection continues to save normally. Users can also save a named version before an experiment.

The common recovery task is to bring back one deleted object without disturbing work done since. A full rollback is a separate, explicit action. Both work offline with MCP disabled.

## What the user sees

Suppose an agent reorganizes an existing collection, then somebody deletes a folder.

| Time | Saved action | What appears in Version history |
| --- | --- | --- |
| 10:00 | Edit the body of Refund twice and change a variable | No entry |
| 10:05 | Agent creates five folders and moves 100 requests in one call | Before organizing 100 requests · Agent |
| 10:10 | Edit Refund again and save | No entry |
| 10:12 | Delete Payments with eight requests | Before deleting Payments · You |
| 10:14 | Change the base URL variable and edit Search | No entry |

**Restore Payments** brings back all eight requests, including the 10:10 body. Search and the base URL keep their 10:14 values. The restored templates use the current variables. **Restore entire collection** from 10:12 would also replace the 10:14 edits. Preview shows this difference before the user commits.

Open **Version history** from the collection menu. Show **Current** above dated entries, newest first. Show the actor, action and affected counts. Use “Before …” for automatic entries and the chosen name for a manual save. Open **Deleted collections** from the catalog menu even if no live collection remains. Both views use the same records. Keep request execution history separate.

![Collection version history](images/collection-history.png)

## Which changes create versions?

One completed command produces at most one automatic version, regardless of the number of nodes or fields it touches. Compare the saved state with the final proposed state. Use stable IDs to identify objects. Names can repeat. A mixed batch follows the strongest rule once, so adding a request while editing four bodies yields one entry.

| Change | Automatic version |
| --- | --- |
| Add, duplicate or remove a request or folder, including an empty folder | Yes, once for the whole operation |
| Move a node to another parent | Yes, once on drop |
| Transfer between collections | One shared version covering both collections |
| Delete a collection | Yes, available from Deleted collections |
| Explicitly remove a saved variable or link | Yes, as a destructive action |
| Merge a bundle into existing collections, or commit a restore | Yes, once for the affected collections |
| Create a new collection, including a complete generated tree | Starts as Current. There is no earlier collection to restore |
| Rename, reorder siblings, edit a description or pin a collection | No |
| Edit a request body, endpoint, HTTP verb, gRPC method, headers, query, auth or TLS | No |
| Add, rename, reorder or edit variables and links | No |
| Type in a draft, send a request, expand a folder or update usage | No |
| Preview, cancel before commit, fail validation, retry the same operation or save an unchanged result | No |

A structural change is a difference in the set of `(node ID, kind, parent ID)` tuples, including collection ownership. Moving a folder counts as one move. For variable and link rows, carry explicit delete intent from the editor and verify the removal against the saved data. Inferring deletion from a disappearing key misclassifies renames. Deleting an unsaved blank row has no effect.

Creating a saved request adds a node. A saved request keeps its identity when its template changes. This deliberately treats a one-character correction and a complete body rewrite alike. The app cannot infer intent from a text diff. For content-only work, **Save version** captures the current saved state on demand, with an optional label. It leaves the live revision and send approvals alone. Unsaved editor text stays outside the snapshot.

Group by the actual command. Saving a request with two new parent folders in an existing collection is one command. One MCP batch is one command. Three independent calls from the same chat remain three commands. No timer or chat-session inference is needed.

## How recovery works

1. **Restore a deleted request or folder.** Offer this first for a deletion. Insert the saved subtree at its original parent and position, clamped to the current child count. Preserve all unrelated objects and settings. If the parent is gone, let the user pick an existing folder in the same collection or its root. If any ID is already live anywhere, refuse the insertion and show where it exists. A move is never presented as a deletion.
2. **Restore a whole version.** Compare the stored state with today's saved state by ID. Preview additions, removals, moves, changed templates, settings, variables and affected send approvals. List all affected collections. Require explicit confirmation for replacement. Restore both sides of a transfer together. Never silently overwrite a third collection to resolve an ID conflict.
3. **Undo a restore.** Before applying either action, capture the current state as another version. Restoring a deleted collection records that it was absent beforehand. That makes removing the recovered copy an explicit, reversible action. Keep the intervening versions available under the same retention rules. Undo restores the whole previous state, including the location of items that survived a reorganization.

The preview shows the effect **now**, which may differ from the original action summary. Recheck every target revision at commit, including a persistent deletion revision for a missing collection. If anything relevant changed, refresh the preview. A missing file alone is insufficient proof of deletion. A missing, corrupt or expired version cannot be applied.

A full snapshot includes the ordered tree, saved templates, names, collection variables, links, description, auth and TLS configuration. Keep current pin, expansion and usage state for surviving objects and use defaults for recovered objects. Exclude environments, resolved values, cached credentials, open drafts, call history and MCP permissions. Show when restoring a template would leave missing variable references. Require local user review for protected binding changes.

![Preview of a folder restore](images/collection-restore.png)

## Agent edits and permissions

The [current implementation](../crates/handshaker-core/src/catalog/mod.rs) already backs up every changed existing collection in an MCP batch, including field edits. Keep that safety property without filling the timeline.

- For an agent action that creates a normal version, return its `previous_version_id`. Store the snapshot once.
- For other saved agent edits, keep one replaceable **Before the last agent edit** entry per collection, separate from the timeline. It covers exactly one call. The next committed agent change to that collection supersedes it, including a change with a timeline entry. Each snapshot has a fresh immutable ID. A superseded ID can never resolve to the newer contents. Use a named version before a multi-call experiment.
- Keep **Allow deletion** off by default. Local history can expire and cannot reverse a request sent to a service. Recovery never sends a request, performs reflection or contacts an auth provider.
- Recompute [execution keys](../crates/handshaker-core/src/catalog/storage.rs) from the current state and proposed result. A recovered, transferred or execution-modified request needs fresh approval. Unchanged surviving requests keep valid grants. Never reinstall old permission files or generation stamps, even if a restored URL matches an earlier approved URL.

Recovery runs in the desktop app. The planned [MCP contracts](agent-collections.md#tool-inventory) can reuse the same engine later. Keep them out of discovery until implemented. Return only safe metadata from `list_collection_versions`. A future `restore_collection_version` uses exact targets, preview by default, a fresh operation ID for commit and an explicit `dry_run: false`. Recheck deletion permission for any replacement or removal and reject protected changes that need local review.

## Storage and commit rules

Start with independent local snapshots of the affected collections. Handshaker already serializes them. Each retained version can be restored directly, even after older versions expire. A Git repository adds repository management and cleanup without solving the choice of when to save, how to handle two collections or which permissions survive a restore. Defer delta chains and shared object storage until measurements justify them.

**Retention.** Keep up to 50 timeline entries per collection and target 128 MiB of new snapshot files per profile. Count shared versions against each collection and their bytes only once. Include manual versions and the last agent copy in the byte budget. Prune oldest complete entries after successful publication. Keep the newest entry even if it alone exceeds the target. Expose one local **Clear history** action with confirmation, including the scope of any shared versions. The history view explains that even named entries can expire. The limits apply automatically.

For a 1 MiB snapshot, 100 consecutive field edits by an agent retain about 1 MiB of snapshot data for that series. Fifty structural edits of the same size retain about 50 MiB. These estimates exclude receipts and temporary files. History is local, bounded and unsuitable as a permanent backup.

### Implementation notes

1. **Unify writes.** Route [desktop commands](../src-tauri/src/commands/collection.rs), the collection part of [bundle import](../src-tauri/src/commands/bundle.rs) and MCP through one core transaction under the profile lock. Replace the two independent writes of a desktop transfer. Submit pending parents and the request in [SaveRequestDialog](../src/features/catalog/SaveRequestDialog.tsx) together. Keep environment import separate. Continue checking `Record::revision` on all content writes, including edits that create no version.
2. **Publish once.** Extend the [existing journal](../crates/handshaker-core/src/catalog/storage.rs) with a version manifest containing format, ID, operation ID, time, actor, reason, counts, affected IDs, before and resulting revisions, presence or absence per target, and a checksum. Save the private payload before committing. Publish the manifest, roots, deletion revisions, grant changes and operation result through the same recoverable commit. A failed required backup stops the write. A pending commit completes on startup before reads. A staged file alone never creates a history entry.
3. **Protect and bound the data.** Stored templates can contain literal secrets. Deleting a value from the live collection leaves older copies in history. Keep files private to the profile, outside live collections, exports, logs and source control. Read metadata for lists and verify payloads on demand. Prune only committed versions outside an active transaction. Preserve retry receipts separately. Replaying a receipt after expiry returns the original result without recreating a version or repeating the mutation.
4. **Read older backups safely.** Existing files in `agent-catalog/versions` can predate a cancelled commit. Verify the envelope and checksum, then match the embedded operation ID and `previous_version_id` to a committed receipt. Show valid older backups separately without guessing which edits were structural. A legacy deletion receipt alone cannot prove the current state of a missing collection. Recovery requires a verified deletion revision. Leave legacy files outside automatic pruning and disclose their size until explicitly cleared. Reject ambiguous targets.
5. **Refresh the desktop.** Emit one [catalog change](../src/features/catalog/catalogSync.ts) per committed mutation, including a restore. Update all affected roots together, keep unsaved text and detach replaced drafts. Change permanent-deletion warnings to explain bounded recovery. A manual checkpoint changes only the history view.

## Acceptance checks

- Save 100 body or variable edits. Verify zero automatic timeline entries, stale edit rejection and invalidation of affected execution grants. Repeat through MCP and verify only the last field edit remains recoverable from the agent copy.
- Run the example above in the desktop app. Restart between deletion and recovery. Verify both selective recovery and the full restore preview, including the newer variable value that would be replaced. Undo the restore.
- Save into two pending folders, move a subtree, drag within one parent and rename a variable. Expect respectively one, one, zero and zero new entries. A manual save followed by a body edit must recover the saved body.
- Delete the last collection and reopen it from Deleted collections. Reject a stale preview after recreation. Move an item from A to B to C and reject an A/B restore that would duplicate the ID in C.
- Interrupt a transfer before and after the journal commit. Verify zero or one committed version respectively, one live copy of each item and no duplicate on retry. Exercise a cancelled legacy backup, damaged checksum, disk full and expiry of a shared entry.
- Test with MCP disabled and with deletion denied. Verify that neither recovery nor a stale client can grant execution, reveal protected data through metadata or trigger a network call.

## Design references

| Product | Lesson for Handshaker |
| --- | --- |
| [Git snapshots](https://git-scm.com/book/en/v2/Getting-Started-What-is-Git%3F) and [git revert](https://git-scm.com/docs/git-revert) | Separate working state from recorded states. Record recovery as a new change. Git reverses a patch. Handshaker restores the selected state. |
| [tldraw history](https://tldraw.dev/sdk-features/history) | One user interaction can group many object changes. Its undo boundaries inform our command boundaries. |
| [IntelliJ IDEA Local History](https://www.jetbrains.com/help/idea/local-history.html) | Recover a deleted object from the history of its parent while keeping later work elsewhere. |
| [Miro board versions](https://help.miro.com/hc/en-us/articles/360021668819-Board-history-versions) | An hourly or end-of-session copy can miss an object created and deleted between captures. Capture immediately before a destructive command. |
| [Airtable snapshots](https://support.airtable.com/articles/2163132802-taking-and-restoring-snapshots-in-airtable) and [trash](https://support.airtable.com/articles/4837035377-managing-trash-in-airtable) | Offer a deliberate snapshot and make deleted containers discoverable outside themselves. Airtable restores a separate base. In-place replacement here needs a preview and a way back. |
