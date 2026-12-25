# Frontend (`src/`) context

The React 18 UI communicates with core only through the `src/ipc/client.ts`
facade, the sole consumer of the generated `src/ipc/bindings.ts`.

## Language

**Body completion**

The pure function `computeCompletion(fullText, caretOffset, {schema, vars})` in
`src/features/bodyview/completion.ts` determines which suggestions to show at
the caret in a request body. It chooses between variables and schema, computes
replacement ranges, and defines the insertion rules. Monaco registration and
the automatic trigger in BodyView both consume its result
(`source: "vars" | "schema" | null`).

_Avoid_ repeating this decision in the completion provider or key handlers.

**Method kind in the UI**

See `crates/handshaker-core/CONTEXT.md` for the definition. One place in the panel
derives the method kind from the reflection catalog. Until the catalog loads,
the kind is **unknown**. The UI hides the badge and shows the unary controls.
During a live call, the controls follow the kind the call opened with. When the
catalog is unavailable, the step's last executed call supplies the fallback kind.

_Avoid_ storing the kind on a draft or saved request, or treating an unknown
kind as unary.

**Call record**

An immutable snapshot of one completed call attempt from Focus. The snapshot
captures the attempt as it enters a terminal state and uses its request ID as
the key. A call record is separate from a Step. Only
`src/features/workflow/callLifecycle.ts` writes records through
`historyStore.record`.

_Avoid_ truncating the recorded request. Core truncates only messages and inline
JSON.

**Call history**

A persistent log of up to 200 call records, newest first. Core alone controls
the order and limit through `retain_newest`. The History dock displays the records
in that order. Opening a row loads its request into Focus without sending it.
Re-run sends it once and creates a new record.

After confirmation in the dock, `historyStore.clear` clears the entire log.
Core renames `history/` to the adjacent `history.clearing/` in one operation,
then deletes the renamed directory. A failure leaves history either intact
or empty.

_Avoid_ confusing call history with an executed step, the in-memory snapshot
of a completed call. Neither supplies data to the other.

**Edit buffer**

Each editable section of Collection Overview (Variables, Links, Auth) keeps a
local edit buffer. It persists every change and reseeds from the store only
when the collection changes. A reload after a save or an external update
leaves the current edit intact.

_Avoid_ deriving the field value from the store on every render.

**Empty auth header/prefix**

Only the edit buffer can hold an empty Header name. On save, an empty name
becomes the default for that auth kind (`authorization` or `x-api-key`).
The store always holds a nonempty name. Normalization happens at save time,
so it leaves typing uninterrupted.

**Placeholder seeding** applies the same rule in reverse. When the saved name
matches the default, `configToForm` leaves Header name empty so the default
appears as a gray placeholder. An empty Prefix means “no prefix” and stays
empty across saves. The API key Prefix field is always visible and editable.

_Avoid_ displaying the default header as an entered value or hiding a saved
prefix.

**Bearer — presentation label**

The UI displays an `env_var` configuration with header `authorization` and
prefix `Bearer ` as Bearer regardless of which tab the user filled in.
This pair always has the same presentation, so the selected tab can change
when the user reopens the form.

_Avoid_ persisting a separate Bearer kind or the selected tab. The header and
prefix determine the presentation.

**Switching auth kinds can discard fields (accepted risk)**

Changing the auth kind saves the new choice immediately. The store retains
only the active configuration. The local edit buffer, which reseeds only when
the collection changes, provides the only protection. Switching kinds can
discard the previous fields without a toast or an undo action. The design
accepts this risk.

_Avoid_ adding an undo stack or retaining inactive configurations as a precaution.

**Stale names in “Apply in environments”**

If an environment is deleted or renamed, its old name remains in the
`environments` list. Both the popover and the summary button show the name
with a strikethrough and a “deleted” hint. The user can uncheck it to remove
it. Renames and deletions do not cascade to the list. A stale name never
matches the active environment.

_Avoid_ hiding stale names or automatically removing them from the store.

**Resolution scope for “Get token” and Send (accepted risk)**

“Get token” resolves `{{vars}}` in OAuth2 fields against the active environment
alone. Send resolves the same fields against both the environment and the
collection variables. The test workflow deliberately keeps the narrower scope
for “Get token”.

_Avoid_ assuming “Get token” can resolve everything highlighted in the OAuth2
fields. Highlighting covers both scopes.
