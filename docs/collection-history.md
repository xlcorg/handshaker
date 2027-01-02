# Catalog version history

Desktop requirements · December 13, 2026 · [MCP catalog contract](agent-collections.md#saving-a-previous-version-is-automatic)

## One history for the whole catalog

Open **Collections → … → Version history**. The [Collections menu](images/collection-menu.png) opens from the last button in the header just below the filter. Keep **Export** and **Import** and replace **Deleted collections** with **Version history**, using the clock and backward arrow. Remove the history action from collection rows. Keep this entry available even when the catalog is empty.

A version describes **every collection in the profile at one point in time**. The actor, action summary and affected names help users find a change. Those names do not restrict the scope of a switch. There is one timeline and one current version. Request execution history remains separate.

![Catalog history](images/collection-history.png)

## Navigation and branches

| Action | Resulting catalog | Current version |
| --- | --- | --- |
| Start with three collections | A, B, C | V1 |
| Delete B | A, C | V2 |
| Create D | A, C, D | V3 |
| Go back to V1 | A, B, C | V1 |
| Return to V3 | A, C, D | V3 |
| Go back to V1 and add E | A, B, C, E | V4, a child of V1 |

Switching versions **does not create a version**. A user can move in either direction. A change made from an older point starts a new continuation. V2 and V3 stay available subject to retention. The timeline marks the current point and shows the parent relationship where paths diverge. There is no branch creation dialog or merge operation.

To recover B, choose the last point that contains it. Show the difference against the entire live catalog before switching. In the example, going from V3 to V1 brings back B **and removes D** from the working catalog. Going forward returns D. The preview names affected collections, additions, removals, moves, template and settings changes, missing variables and lost execution approvals. No individual request, folder or collection restore controls apply to a catalog version.

![Review a catalog switch](images/collection-restore.png)

## Version boundaries

The initial state is the baseline. Each qualifying command produces one child describing its **result**. Classify the net change by stable object IDs, kinds and parent relationships. For example, an agent creating five folders and moving 100 requests in a single batch produces one version.

| Saved action | New timeline entry |
| --- | --- |
| Create or delete a collection, including an empty one | Yes |
| Add, duplicate or delete a request or folder | Yes |
| Move to another parent or transfer across collections | Yes, one entry for the whole operation |
| Explicitly remove a saved variable or link, or merge a changed bundle | Yes |
| Choose Save version, optionally with a name | Yes, for the complete catalog |
| Edit a template, body, endpoint, variable value, link or settings | No |
| Rename or reorder siblings, pin, navigate or send | No |
| Switch versions, preview, cancel, retry or make no change | No |

A field edit updates the working copy. Leaving that version preserves the working copy without adding a row. Returning resumes the saved edits. Returning explicitly to the original snapshot of the current version discards its working edits only after preview and confirmation. Unsaved editor text remains separate. Switching must never implicitly recreate a default collection, even across a restart with an empty catalog.

## Safety and storage

- Keep private snapshots in the local profile. Store immutable collection content once and reuse it across versions. A version must remain readable after an older parent expires. No Git repository is required.
- Keep up to 50 points for the whole catalog and target 128 MiB of new snapshot data per profile. Count shared content once. Keep the current point and its immediate parent even if they exceed the byte target, so the last deletion stays reversible. Manual versions can expire. Confirm clearing the exact reviewed history and keep the live catalog intact.
- Compatible older backups can cover fewer collections. Identify them separately, verify their checksums and commit evidence and never infer deletion of unrelated roots from missing data. The agent's temporary recovery copy for a field edit is also separate from the timeline. Applying a backup is an edit, distinct from navigating between catalog versions.
- Serialize desktop and agent writes through the [profile coordinator](../crates/handshaker-core/src/catalog/coordinator.rs). It holds the profile lock while it checks the preconditions, commits and notifies. The first valid commit wins, and a waiting writer is checked against the result. Never hold the lock while a user types or a network call runs. A rename acquires the active environment before the lock.
- Send one change notification per committed change. A switch between identical trees also sends one because the current version moved. Reads, previews, unchanged results, rejected writes, receipt retries and changes cancelled before the commit send none. A change that commits despite cancellation still sends one.
- A commit must durably publish the catalog, history position, grant changes and operation result together. Recover interrupted publications on startup. A stale selection, catalog revision or approval must require a new preview.
- Preserve current display preferences and usage where IDs survive. Never restore old execution grants, cached tokens, environments, generation stamps or call history. A restored or execution-modified request needs a new approval. Keep the MCP deletion switch off by default. Switching uses no network calls. Expose history navigation only in the desktop app.
- A successful switch updates the sidebar and affected editors together. Preserve unsaved drafts and recheck stale saves. A failure leaves the prior state accessible or completes journal recovery before further writes.

## Acceptance checks

1. Reproduce the table above. Switch repeatedly with no increase in version count. Restart, follow either path and verify the full set of IDs and the current position.
2. Remove the last collection and reopen an empty profile. Use the same menu to return to the preceding version.
3. Edit a body and a variable repeatedly. Switch away and back. Verify the edits survive without timeline entries, then check explicit reset and stale preview rejection.
4. Move a request from A through B to C and switch to the state where A owned it. Verify a single copy, no inherited approval and no service traffic.
5. Interrupt publication, retry an MCP batch, verify older backups and clear only after reviewing the current list. Exercise retention with shared content, a non-latest current point and a branch.

## Design references

[Git snapshots](https://git-scm.com/book/en/v2/Getting-Started-What-is-Git%3F) illustrate reusing unchanged content across project versions. [tldraw history](https://tldraw.dev/sdk-features/history) groups many object changes into a single action. [Airtable snapshots](https://support.airtable.com/articles/2163132802-taking-and-restoring-snapshots-in-airtable) cover all tables in a base. The unit in Handshaker is the full catalog.
