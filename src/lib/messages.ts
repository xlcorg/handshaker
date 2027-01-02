import type { ImportProblemIpc, UrlProblemIpc } from "@/ipc/client";

const variableResolution = {
  unresolved: (vars: string[]) => `Unresolved: ${vars.join(", ")}`,
  cycle: (chain: string[]) => `Cycle: ${chain.join(" → ")}`,
} as const;

const mcpSettingsUnreadable =
  "MCP settings are unreadable. Check mcp_config.json in the Handshaker data directory.";

/**
 * Centralized, English-first UI copy. Direct-import (no t() / runtime i18n yet) — a
 * small vertical slice to validate the approach before wider migration. Typed
 * `as const` so call sites get literal types and a missing key fails to compile.
 */
export const messages = {
  workflow: {
    focus: {
      save: "Save",
      noActiveRequest: "No active request — pick a method in the sidebar.",
      duplicateRequest: "Duplicate request",
      duplicatedAs: (name: string) => `Duplicated as "${name}"`,
    },
    methodChange: {
      title: "Change method?",
      body: (
        fromService: string,
        fromMethod: string,
        toService: string,
        toMethod: string,
      ) =>
        `${fromService} / ${fromMethod} is saved. Create a new request for ${toService} / ${toMethod}, or change this request.`,
      cancel: "Cancel",
      create: "Create new",
      change: "Change current",
    },
    draft: {
      newRequest: "New request",
      savedRequestFallback: "Saved request",
    },
    selector: {
      newWorkflow: "New workflow",
    },
    requestTabs: {
      request: "Request",
      metadata: "Metadata",
      auth: "Auth",
      fieldHints: "Field hints",
      toggleFieldHints: "Toggle field hints",
      resetTemplate: "Reset body to template",
      authEffective: "Effective authentication for this request",
      authKind: (kind: string) => `Kind · ${kind}`,
      basicUsername: (username: string) => `Username · ${username}`,
      variable: (name: string) => `Variable · ${name}`,
      header: (name: string) => `Header · ${name}`,
      prefix: (prefix: string) => `Prefix · ${prefix}`,
      tokenUrl: (url: string) => `Token URL · ${url}`,
      clientId: (id: string) => `Client ID · ${id}`,
      scopes: (scopes: string[]) => `Scopes · ${scopes.join(" ")}`,
    },
    tls: {
      // Tri-state address-bar lock. `override` is the per-request choice; `defaultTls`
      // is the collection default an inherited (null) override resolves to.
      tooltip: (override: boolean | null, defaultTls: boolean): string =>
        override === null
          ? `TLS: inherit (collection: ${defaultTls ? "on" : "off"}) — click to force on`
          : override
            ? "TLS: on (override) — click to force off"
            : "TLS: off (override) — click to inherit",
      aria: (override: boolean | null): string =>
        override === null ? "TLS inherit" : override ? "TLS on" : "TLS off",
    },
    send: {
      variableCycle: (chain: string[]) =>
        `Variable cycle: ${chain.join(" → ")}`,
      unresolvedVariables: (names: string[]) =>
        `Unresolved variables: ${names.map((v) => `{{${v}}}`).join(", ")}`,
    },
    /** Client-side (non-gRPC-status) failure faces — `netDiagnostics.ts`. */
    fault: {
      timedOut: (timeoutMs: number) => `Request timed out after ${timeoutMs}ms`,
      cancelled: "Request cancelled",
      unresolvedVariable: (name: string) => `Unresolved variable: ${name}`,
      /** `stream_message` for a released store or a stale row (expanded timeline row). */
      streamMessageNotFound:
        "Message no longer available — the stream was released",
      /** `stream_send` / `stream_half_close` on a call that is not open (not yet Opened,
       *  half-closed, ended or cancelled). */
      streamClosed: "Stream is not open — the message was not sent",
      /** `stream_save_messages` / `stream_assemble` on a released (or never opened) call. */
      streamNotFound: "Stream no longer available — it was released",
      /** `stream_assemble` for a field that is not a `bytes` candidate of the response type. */
      streamFieldNotFound:
        "This field is not a bytes field of the response type",
      /** The kind gate refused the call: `actual` is the contract's kind, `expected` the
       *  path it was called through. Kinds in human form (`methodKind.label`). */
      kindMismatch: (
        service: string,
        method: string,
        expected: string,
        actual: string,
      ) => `${service}/${method} is ${actual} but was called as ${expected}`,
      /** The `kind_mismatch` face hint — the remedy only (the pinned message already names
       *  the method and both kinds). */
      kindMismatchHint: "Refresh reflection, then send again.",
      /** Actionable hint per fault kind (empty ⇒ no hint shown); `kind_mismatch` has its
       *  own entry — see `kindMismatchHint`. */
      hint: {
        refused:
          "Nothing is listening at that address/port. Check the host, port, and that the server is running.",
        tls: "TLS negotiation failed. Verify the scheme, the server certificate, or disable verification for self-signed certs.",
        dns: "The hostname could not be resolved. Check the address for typos or your network/DNS.",
        timeout:
          "The server did not respond before the request deadline. Raise it in Settings → Network or check the server.",
        cancelled: "Request was cancelled.",
        encode:
          "The request body could not be encoded for this method. Check the JSON against the contract.",
        decode:
          "The server's response could not be decoded — the method's contract may be stale. Refresh reflection.",
        auth: "Authentication could not be prepared. Check the auth configuration and its variables.",
        other: "",
      },
    },
    addressBar: {
      hostPlaceholder: "host:port",
      send: "▶ Send",
      /** Primary button of a client-streaming / bidi method: Open sends no message. */
      open: "▶ Open",
      /** Segmented controls while a two-way stream is open. */
      sendMessage: "Send message ▸",
      /** Half-close of the outbound side (glossary term stays in core / docs); the icon
       *  lives in `CallControls`, never as a glyph in this string. */
      halfClose: "End stream",
      /** ARIA label of the segmented group. */
      streamControlsAria: "Stream controls",
      cancel: "Cancel",
    },
    toast: {
      alreadyInCollection: (name: string) => `Already in "${name}"`,
      savedTo: (collection: string, folder: string) =>
        `Saved to ${collection} / ${folder}`,
    },
  },
  catalog: {
    sidebar: {
      filterPlaceholder: "Filter collections…",
      newRequest: "New request",
      newHttpRequest: "New HTTP request",
      newCollection: "New collection",
      collections: "Collections",
      collapseAll: "Collapse all",
      expandAll: "Expand all",
      export: "Export",
      import: "Import",
      // The desktop control scripts also select these exact accessible names.
      aria: {
        filter: "collection-filter",
        clearFilter: "Clear collection filter",
        newItem: "new-item",
        newRequest: "new-request",
        newHttpRequest: "new-http-request",
        newCollection: "new-collection",
        collapseAll: "collapse all",
        expandAll: "expand all",
        collectionActions: "collection actions",
        export: "export",
        import: "import",
      },
      defaultFolderName: "New folder",
      defaultCollectionName: "New collection",
    },
    edits: {
      status: {
        saving: "Saving",
        saved: "Saved",
        incomplete: "Rows without a unique name aren't saved",
        failed: "Failed",
        conflict: "Conflict",
        detached: "Not autosaved",
      },
      /** Explains the actions beside a draft whose autosave is off or has stopped. */
      hint: {
        failed: "Autosave stopped. Reload the request or save your draft as a copy.",
        conflict: "The saved request changed or was removed. Reload it or save your draft as a copy.",
        detached: "This call differs from the saved request. Save it as a copy or reload the request.",
      },
      fields: {
        name: "Name",
        pinned: "Pin",
        description: "Description",
        tls: "TLS defaults",
        auth: "Authorization",
        variables: "Variables",
        links: "Links",
        request: "Request",
      },
      unknownCollection: "Unknown collection",
      target: (item: string, collection: string) => `“${collection}” · ${item}`,
      failed: (target: string) => `${target} — Save failed. Reload the collection and check your changes.`,
      unconfirmed: (target: string) => `${target} — Save unconfirmed. Reload the collection and check your changes.`,
      conflict: (target: string) => `${target} — The saved value changed or was removed. Reload before editing it again.`,
      recovery:
        "Restart Handshaker to recover the pending catalog change. Collection changes are paused until then. You can still send requests.",
      configuration: (target: string) =>
        `${target} — Save failed. ${mcpSettingsUnreadable}`,
      settingsUnreadable: `Couldn't change the collections. ${mcpSettingsUnreadable}`,
      refreshFailed: "Couldn't refresh the collections. Reload to see the saved values.",
      reload: "Reload",
      dismiss: "Dismiss",
      saveAsCopy: "Save as copy",
      reloadRequest: "Reload request",
    },
    treeActions: {
      starterName: "My Collection",
      unknownItem: "item",
      unknownCollection: "collection",
      createFailed: (name: string) => `Couldn't create "${name}"`,
      deleted: (name: string) => `Deleted "${name}"`,
      deleteFailed: (name: string) => `Couldn't delete "${name}"`,
      renamed: (name: string) => `Renamed to "${name}"`,
      renameFailed: (name: string) => `Couldn't rename "${name}"`,
      pinned: (name: string) => `Pinned "${name}"`,
      unpinned: (name: string) => `Unpinned "${name}"`,
      pinFailed: (name: string) => `Couldn't update pin for "${name}"`,
      expandFailed: "Couldn't save expansion",
      addFailed: (type: "folder" | "request") => `Couldn't add ${type}`,
      duplicateFailed: (name: string) => `Couldn't duplicate "${name}"`,
      moved: (name: string) => `Moved "${name}"`,
      moveFailed: (name: string) => `Couldn't move "${name}"`,
    },
    versions: {
      title: "Version history",
      current: "Current",
      modified: "With edits",
      unknownDate: "Unknown date",
      other: "Other branch",
      later: "Later version",
      from: (name: string, time: string) => `From “${name}” · ${time}`,
      deleteCollection: "Delete collection?",
      deleteFolder: "Delete folder and its contents?",
      deleteRequest: "Delete request?",
      deleteHint: "To undo this deletion, switch all collections to an earlier version from Version history.",
      empty: "No versions yet. Save the current state or make a structural change to start the history.",
      scope: "One history for all collections. Choose a version to review the changes.",
      retention: "Local versions can expire, including named versions.",
      agentCopy: "Agent recovery copy",
      manual: "Saved version",
      agent: "Agent",
      you: "You",
      copies: (size: string) => `Recovery copies · ${size}`,
      copyHint: "These copies cover individual collections. Restoring one creates a new catalog version.",
      legacy: "Older backup",
      automatic: "Updated collections",
      baseline: "Initial state",
      created: "Created collection",
      removed: "Deleted collection",
      deletedItems: "Deleted items",
      addedItems: "Added items",
      movedItems: "Moved items",
      transferred: "Moved items between collections",
      imported: "Imported collections",
      recovered: "Restored a recovery copy",
      back: "Back",
      cancel: "Cancel",
      retry: "Try again",
      loading: "Loading versions…",
      failed: "Couldn't load the versions.",
      save: "Save version",
      saveHint: "Save the current state of all collections. Open drafts stay as they are.",
      label: "Version name (optional)",
      saved: "Version saved",
      saveFailed: "Couldn't save the version.",
      clear: "Clear history",
      clearTitle: "Clear version history?",
      clearText: "Permanently remove saved versions, other branches and recovery copies for all collections on this device. The current collections stay as they are.",
      cleared: "Version history cleared",
      clearFailed: "Couldn't clear version history.",
      previewTitle: "Review changes",
      switchHint: "Switch all collections together. Your edits stay with the version you leave.",
      resetHint: "Resetting discards edits made since this version was saved. Save a new version first to keep them.",
      copyWarning: "This backup covers only the listed collections. Restoring replaces their saved content and creates a new catalog version.",
      previewBusy: "Comparing with the current catalog…",
      previewFailed: "Couldn't preview this version.",
      truncated: (count: number) => `Showing the first ${count} changes.`,
      noChanges: "The current catalog already matches this state.",
      identical: "The collections are identical. Switching changes only the current version.",
      affected: "Affected collections",
      protected: "This affects collections with authentication or protected settings. Review them before continuing.",
      missing: (names: string) => `Missing collection variables — ${names}`,
      grants: (n: number) => `${n} agent send ${n === 1 ? "approval" : "approvals"} will be revoked.`,
      revoked: "Restored requests need new agent approval.",
      restoreFailed: "Couldn't apply these changes.",
      refreshed: "Review the updated preview before trying again.",
      switched: "Switched catalog version",
      resetDone: "Reset to saved version",
      restored: "Recovery copy restored",
      switchVersion: "Switch version",
      reset: "Reset to saved version",
      restoreCopy: "Restore copy",
      changes: {
        added: "Added",
        removed: "Removed",
        moved: "Moved",
        changed: "Changed",
        settings: "Settings",
        variables: "Variables",
        links: "Links",
        grants: "Approvals revoked",
        roots_added: "Collections added",
        roots_removed: "Collections removed",
      },
    },
    transfer: {
      exportFileName: "handshaker-export.json",
      collectionFileName: (name?: string) => `${name ?? "collection"}.json`,
      exportFilter: "Handshaker export",
      importFilter: "Handshaker or Postman exports",
      importChanged: "The import changed. Select the files again to review the changes.",
      environmentConflict:
        "Handshaker cannot match environments safely. Check for duplicate names and conflicting authorization settings, then try again.",
      importProblem: (p: ImportProblemIpc): string => {
        switch (p.type) {
          case "read_failed":
            return "Cannot read the selected files. Check that they exist and are accessible.";
          case "too_many_files":
            return "Select fewer files or split the archive into smaller ZIP files.";
          case "too_large":
            return "Import up to 128 MiB of uncompressed data at a time.";
          case "too_deep":
            return "Too many nested folders. Reduce the folder depth and try again.";
          case "invalid_json":
            return `Invalid JSON at line ${p.line}, column ${p.column}.`;
          case "invalid_yaml":
            return "Check the YAML in the Postman workspace.";
          case "invalid_definition":
            return "A Postman collection definition is invalid or appears more than once.";
          case "invalid_archive":
            return "Cannot read the Postman ZIP file. Check the archive and try again.";
          case "unsafe_archive_path":
            return "The ZIP file contains an invalid path. Create a new archive and try again.";
          case "invalid_backup":
            return "This Handshaker export is invalid or requires a newer version of Handshaker.";
          case "mixed_formats":
            return "Import a Handshaker export separately from other files.";
          case "unsupported_format":
            return "Select a Handshaker export or a Postman collection, environment or globals file.";
          case "no_data":
            return "No supported collections, environments or globals were found.";
          case "duplicate_environment":
            return "The same environment appears more than once. Select only one copy.";
          case "duplicate_collection":
            return "The same collection appears more than once. Select only one copy.";
          case "duplicate_item":
            return "Two items in a Postman collection have the same ID. Check the export.";
          case "protected_collection":
            return `Cannot update "${p.name}". Remove local collection authorization and enable TLS verification before reimporting from Postman.`;
        }
      },
      importFailed: "Cannot import the selected files. Check the export and try again.",
      saveFailed: "Cannot save the import. Check available disk space and write permissions.",
      fileDialogFailed: "Cannot open the file dialog. Try again.",
      exportMissing: "This collection is unavailable. Select another collection and try again.",
      exportFailed: "Cannot save the export. Choose a writable location and try again.",
      preparing: "Preparing import…",
      importing: "Importing collections and environments…",
      exported: "Exported",
      imported: (added: number, updated: number) =>
        `Imported — ${added} added, ${updated} updated`,
    },
    importDialog: {
      title: "Import collections?",
      cancel: "Cancel",
      confirm: "Import",
      postman: {
        title: "Import from Postman?",
        kinds: {
          collection: "Collection",
          environment: "Environment",
          globals: "Globals",
        },
        totals: (collections: number, environments: number) =>
          `${collections} ${collections === 1 ? "collection" : "collections"} · ${environments} ${environments === 1 ? "environment" : "environments"}`,
        counts: (requests: number, grpc: number, variables: number) => {
          const vars = `${variables} ${variables === 1 ? "variable" : "variables"}`;
          return requests > 0 ? `${requests - grpc} HTTP · ${grpc} gRPC · ${vars}` : vars;
        },
        globals: "Globals become a regular environment. Select it to use those variables.",
        merge: (n: number) =>
          `${n} ${n === 1 ? "item already exists" : "items already exist"}. Imported requests and variables replace matching ones. Local additions are kept.`,
        sources: "Postman import details",
        review: (n: number) => `${n} ${n === 1 ? "request needs" : "requests need"} review`,
        reviewHint: "Check for omitted uploads, NTLM credentials or missing URLs before sending.",
        update: "Update",
        skipped: "Skipped",
        skippedTotals: (requests: number, variables: number) => {
          const parts = [];
          if (requests) parts.push(`${requests} ${requests === 1 ? "request" : "requests"}`);
          if (variables) parts.push(`${variables} ${variables === 1 ? "variable" : "variables"}`);
          return `${parts.join(" and ")} skipped`;
        },
        method: "Unsupported method",
        body: "Unsupported body",
        auth: "Unsupported authorization",
        invalid: "Invalid request",
        variable: "Skipped variable",
        scripts: "Postman scripts are skipped and never run.",
        empty: "No supported requests or variables to import.",
        plaintext: "Imported values, including secrets, are stored in plain text on this device.",
      },
      body: (
        collections: number,
        environments: number,
        existing: number,
      ): string => {
        const collectionWord = collections === 1 ? "collection" : "collections";
        const environmentWord =
          environments === 1 ? "environment" : "environments";
        const totals = `${collections} ${collectionWord} and ${environments} ${environmentWord} will be imported.`;
        const updated =
          existing > 0
            ? ` ${existing} already ${existing === 1 ? "exists" : "exist"} and will be updated.`
            : "";
        return `${totals}${updated} Matching items are updated. Items only on this machine are kept. Nothing is deleted.`;
      },
    },
    rowMenu: {
      addRequest: "Add request",
      addHttpRequest: "Add HTTP request",
      addFolder: "Add folder",
      rename: "Rename",
      duplicate: "Duplicate",
      export: "Export",
      delete: "Delete",
    },
    saveDialog: {
      /** Dialog heading — the two modes rename vs. save-as-new. */
      title: (originBound: boolean): string =>
        originBound ? "Update request" : "Save request",
      /** Screen-reader description of the dialog; the two modes offer different controls. */
      description: (originBound: boolean): string =>
        originBound
          ? "Rename this request and update the copy already saved in its collection."
          : "Name the request and choose the collection or folder to save it in.",
      /** Label + aria-label for the request-name field. */
      requestNameLabel: "Request name",
      recommendationTitle: "Recommended location",
      addToRecommended: "Add",
      add: "Add",
      cancel: "Cancel",
      save: "Save",
      defaultRequestName: "My request",
      searchCollectionOrFolder: "Search collection or folder",
      nameLabel: "Name",
    },
    overview: {
      close: "Close",
      /** Header summary — "2 folders · 5 requests". */
      counts: (folders: number, requests: number): string =>
        `${folders} ${folders === 1 ? "folder" : "folders"} · ${requests} ${
          requests === 1 ? "request" : "requests"
        }`,
      tabs: {
        overview: "Overview",
        auth: "Authorization",
        variables: "Variables",
      },
      name: {
        saveHint: "Save (↵)",
        cancelHint: "Cancel (Esc)",
      },
      description: {
        title: "Description",
        desc: "What this collection is for — shown to anyone you share it with.",
        placeholder: "Describe what this collection is for. Markdown supported.",
        save: "Save",
        cancel: "Cancel",
        cancelHint: "Esc to cancel",
        add: "Add a description",
        emptyHint: "Explain what the collection covers, conventions, required variables…",
        edit: "Edit description",
      },
      tls: {
        title: "TLS defaults",
        desc: "The transport security new requests in this collection start with.",
        enable: "Use TLS by default",
        enableHint: "New requests in this collection start with TLS enabled.",
        skipVerify: "Skip certificate verification",
        skipVerifyHint: "Accept self-signed or mismatched certs.",
        skipVerifyDisabled: "Enable TLS to configure verification.",
        skipVerifyWarning:
          "Connections won't validate server certificates. Use only for local or trusted endpoints.",
      },
      requests: {
        title: "Requests",
        desc: "Saved requests in this collection. Click any row to open it.",
        /** Row tooltip on the usage column. */
        lastUsed: (when: string) => `Last used ${when}`,
      },
      auth: {
        title: "Authorization",
        desc: "A single auth config applied to this collection's requests (a request can override it).",
        /** Auth-kind toggle options. */
        kinds: {
          none: "None",
          bearer: "Bearer",
          basic: "Basic",
          apikey: "API key",
          oauth2: "OAuth2",
        },
        /** Empty-state copy for the `none` kind. */
        none: "No authentication is attached to this collection's requests.",
        tokenLabel: "Token",
        username: "Username",
        password: "Password",
        usernamePlaceholder: "{{username}}",
        passwordPlaceholder: "{{password}}",
        basicHint: "Use variables for credentials. Literal passwords are saved in plain text.",
        tokenPlaceholder: "BEARER_TOKEN_VAR",
        headerName: "Header name",
        /** Grey placeholder = the kind default (shown when the field is left empty). */
        headerNamePlaceholderApiKey: "x-api-key",
        headerNamePlaceholderOauth: "authorization",
        prefixPlaceholder: "Bearer ",
        valueLabel: "Value",
        valuePlaceholder: "API_KEY_VAR",
        tokenUrl: "Token URL",
        tokenUrlPlaceholder:
          "https://idp/realms/x/protocol/openid-connect/token",
        clientId: "Client ID",
        clientSecret: "Client secret",
        clientSecretPlaceholder: "{{secret}}",
        scope: "Scope",
        scopePlaceholder: "scope-a scope-b",
        headerAndPrefix: "Header & prefix",
        prefix: "Prefix",
        getToken: "Get token",
        gettingToken: "Getting token…",
        /** Token lifetime shown next to a fetched token. */
        tokenExpiry: (minutes: number) => `expires in ${minutes} min`,
        copyToken: "Copy token",
        tokenCopied: "Token copied",
        copyTokenFailed: (reason: string) => `Couldn't copy token: ${reason}`,
        applyInEnvironments: "Apply in environments:",
        allEnvironments: "All environments",
        noEnvironments: "No environments",
        /** Hint marking an environment name in the gating list that no longer exists (deleted/renamed). */
        envDeletedHint: "deleted",
        /** Native title on a dead env name; explains the strike-through and how to clean it. */
        envDeletedTitle:
          "This environment no longer exists — uncheck to remove it from the list.",
        /** Default placeholder for the shared env-var field subcomponent. */
        envVarNamePlaceholder: "ENV_VAR_NAME",
        /** Footer hint; the `{{variables}}` sample stays a <code> element in the component. */
        hintBefore: "Basic and OAuth2 fields accept",
        hintAfter:
          ". Bearer and API key use an OS environment variable name.",
      },
      variables: {
        title: "Variables",
        desc: "Collection-wide key/value pairs, reusable as {{name}} inside requests.",
        emptyTitle: "No collection variables yet.",
        /** The `{{name}}` sample between the two parts stays a monospace element. */
        emptyHintBefore: "Reusable values like base URLs or IDs — referenced as",
        emptyHintAfter: "in requests.",
        columnName: "Name",
        columnValue: "Value",
        namePlaceholder: "name",
        valuePlaceholder: "value",
        valueAria: "variable value",
        add: "Add variable",
        remove: "Remove",
        removeAria: "Remove variable",
      },
      links: {
        title: "Links",
        desc: "External tooling for this service — dashboards, logs, docs.",
        columnName: "Name",
        columnUrl: "URL",
        namePlaceholder: "Grafana",
        urlPlaceholder: "https://grafana.example/d/abc",
        nameAria: "link name",
        urlAria: "link URL",
        add: "Add link",
        remove: "Remove",
        removeAria: "Remove link",
        reorderAria: "Reorder link",
        emptyTitle: "No links yet.",
        emptyHint:
          "Grafana, logs or docs for the service this collection talks to.",
        openAria: "Open link",
        openHint: (url: string) => `Open ${url}`,
        openFailed: (url: string) => `Could not open ${url}`,
        resolving: "Resolving…",
        ...variableResolution,
        emptyUrl: "No URL set",
        editAria: "Edit links",
        dialogTitle: "Links",
        dialogDesc:
          "External tooling for this collection — dashboards, logs, docs.",
        done: "Done",
        overflowAria: (n: number) => `${n} more link${n === 1 ? "" : "s"}`,
        placement: {
          title: "Collection links",
          hint: "Where a collection's quick-links appear: a strip below the header, or inline chips in the header.",
          strip: "Strip",
          header: "Header",
        },
      },
    },
  },
  palette: {
    title: "Command palette",
    description:
      "Search collections and saved requests by name, then open one.",
    searchFlat: "Search collections and requests…",
    searchScoped: (name: string) => `Search methods in ${name}…`,
    groupCollections: "Collections",
    groupRequests: "Requests",
    groupMethods: (name: string) => `${name} · methods`,
    emptyScoped: (name: string) => `No methods in ${name}`,
    emptyFlat: "Start typing to find a collection or method",
    emptyNoMatch: "No matches",
    drillIn: "drill in",
    footerComplete: "complete",
    footerOpen: "open",
    footerClose: "close",
  },
  switcher: {
    title: "Recently opened",
    overview: "Collection overview",
  },
  contract: {
    pickMethod: "Pick a method — its contract appears here.",
    schemaUnavailable: (side: "input" | "output") =>
      `${side === "input" ? "Request" : "Response"} schema unavailable.`,
    unavailable:
      "Contract unavailable — the method schema was not received (reflection is off or the server is unreachable).",
  },
  bodyview: {
    menu: {
      /** Context-menu toggle label — reads as the action a click performs. */
      wordWrap: (wrapped: boolean): string =>
        wrapped ? "Disable word wrap" : "Enable word wrap",
    },
  },
  vars: {
    ...variableResolution,
    suggest: {
      moreResults: (count: number) => `…${count} more — keep typing`,
    },
    builtin: {
      /** Tag shown on a builtin candidate (origin is "builtin" in data). */
      tag: "dynamic",
      /** name → one-line description (shown as the candidate preview). Keys must cover
       *  every generated `BuiltinName` — indexing in features/vars/candidates.ts fails
       *  to compile when a description is missing. */
      desc: {
        $guid: "v4 GUID · generated on send",
        $guid7: "v7 GUID (time-ordered) · generated on send",
        $timestamp: "Unix time, seconds · generated on send",
        $unixMs: "Unix time, milliseconds · generated on send",
        $isoTimestamp: "ISO-8601 UTC · generated on send",
        $randomInt: "Random integer 0–1000 · generated on send",
      },
    },
  },
  response: {
    tabs: {
      body: "Body",
      trailers: "Trailers",
      headers: "Headers",
      contract: "Contract",
    },
    empty: {
      awaitingFirstCall: "Awaiting first call",
      awaitingFirstCallDesc:
        "Hit Send to invoke. Response body, trailers and timing will appear here.",
    },
    error: {
      noDetails: "No google.rpc details attached.",
    },
    /** Client-side (non-gRPC-status) failure face (`ClientErrorView.tsx`). */
    clientError: {
      title: {
        refused: "Service unavailable",
        tls: "TLS handshake failed",
        dns: "Host not found",
        timeout: "Request timed out",
        cancelled: "Request cancelled",
        encode: "Request couldn't be encoded",
        decode: "Response couldn't be decoded",
        auth: "Authentication failed",
        kind_mismatch: "Method kind mismatch",
        other: "Request failed",
      },
      /** Shown when the fault kind has no specific hint. */
      fallbackHint:
        "The request could not be completed. Check the address, port and TLS setting, then try again.",
      /** Label above the raw error text. */
      errorLabel: "Error",
    },
    save: {
      /** Context-menu item — trailing ellipsis signals a dialog opens. */
      toFileMenu: "Save response to file…",
      /** Header-icon tooltip — no ellipsis. */
      toFileTooltip: "Save response to file",
      /** Success-toast action button (reveal-in-folder). */
      showInFolder: "Show in folder",
      saved: "File saved",
      openFile: "Open file in the default application",
      openNamedFile: (name: string) => `Open ${name}`,
      openFailed:
        "Couldn't open the file. It may have been moved or deleted, or no default application is available.",
      revealFailed:
        "Couldn't show the file in its folder. It may have been moved or deleted.",
      failed: "Couldn't save",
    },
  },
  /** Stream call response pane (glossary: Stream call, Stream end, Cancel — core `CONTEXT.md`). */
  stream: {
    tabs: {
      messages: "Messages",
    },
    empty: {
      awaitingTitle: "Stream open — awaiting messages",
      awaitingDesc:
        "Messages appear here as the server sends them, newest first.",
      /** Two-way (client / bidi) call open, nothing sent or received yet. */
      sendTitle: "Stream open — send messages",
      sendDesc:
        "Send message emits the current body as one message; End stream ends your side.",
      /** Two-way call after Half-close, nothing received yet. */
      halfClosedTitle: "Half-closed — waiting for the server",
      halfClosedDesc:
        "Your side is closed; the server's messages and status appear here.",
      /** Search matched no row (the rows are still there — clear the box). */
      noMatch: "No messages match",
    },
    /** Thin toolbar above the timeline: search over previews + `shown / total`. */
    toolbar: {
      searchPlaceholder: "Search messages…",
      /** ARIA label of the search box. */
      searchAria: "Search messages",
      /** Counter shown only while a filter hides rows. */
      shownOfTotal: (shown: number, total: number) => `${shown} / ${total}`,
      /** Direction chips (two-way streams only). */
      directionAria: "Filter by direction",
      all: "All",
      received: "Received",
      sent: "Sent",
    },
    /** Strip above the rows after a rejected Send message (the stream stays open). */
    sendFault: {
      title: "Message not sent",
      dismiss: "Dismiss",
    },
    row: {
      /** ARIA label of the direction arrow on a row. */
      received: "received",
      sent: "sent",
      /** Ordinal of a message in the timeline (one numbering for both directions). */
      index: (n: number) => `#${n}`,
      /** ARIA label of the expandable row button. */
      toggleAria: (n: number) => `Message #${n}`,
    },
    /** Expanded row body (Monaco) states while a `> 64 KiB` message is fetched on demand. */
    body: {
      loading: "Loading message…",
      loadFailed: (reason: string) => `Could not load message: ${reason}`,
    },
    /** Red strip above the rows after a non-OK End: `<code> <NAME> · message`. */
    strip: {
      seeTrailers: "See trailers",
    },
    /** Export menu behind the toolbar icon (Save messages / Assemble) and its toasts. */
    export: {
      /** ARIA label + tooltip of the toolbar icon. */
      menuAria: "Export",
      /** All inbound messages as one JSON array — also Ctrl/Cmd+S on the pane. */
      saveMessages: "Save messages to file…",
      /** Single candidate: one item naming the field path. */
      assembleFrom: (path: string) => `Assemble file from \`${path}\`…`,
      /** Several candidates: the submenu trigger; one `assembleFrom` item per path inside. */
      assembleSubmenu: "Assemble file from…",
      /** Saved-file toast detail: bytes written, messages that carried the field, of all. */
      assembled: (size: string, written: number, total: number) =>
        `${size} from ${written} of ${total} messages`,
      /** Appended (`· …`) when the assembled call was cancelled — the file may be partial. */
      streamCancelled: "stream cancelled",
    },
    /** Footer statusline (status only; the controls stay in the address bar). */
    footer: {
      opening: "OPENING",
      streaming: "STREAMING",
      halfClosed: "HALF-CLOSED",
      ok: "OK",
      cancelled: "Cancelled",
      msgs: (n: number) => (n === 1 ? "1 msg" : `${n} msgs`),
    },
  },
  /** Method kind (see `src/CONTEXT.md`): badge labels for the three streaming kinds.
   *  Unary shows no badge, and so does an unknown kind (catalog not there yet). */
  methodKind: {
    badge: {
      server: "stream",
      client: "client",
      bidi: "bidi",
    } satisfies Record<"server" | "client" | "bidi", string>,
    /** Human form of a kind for prose (faces, hints). */
    label: {
      unary: "unary",
      server: "server-streaming",
      client: "client-streaming",
      bidi: "bidirectional",
    } satisfies Record<"unary" | "server" | "client" | "bidi", string>,
  },
  shell: {
    methodPicker: {
      selectMethod: "Select a method",
      searchPlaceholder: "Find service.method…",
      noMatch: (query: string) => `No methods match "${query}"`,
      /** Hover «+» on a method row. */
      quickAddAria: (method: string) => `Add ${method} to collection`,
      quickAddTitle: "Add to collection",
    },
    keyboard: {
      shortcutsTitle: "Shortcuts",
      sendRequest: "Send request",
      toggleSidebar: "Toggle sidebar",
      wordWrap: "Word wrap",
      splitDirection: "Split direction",
      recentSwitcher: "Recently opened",
    },
    titlebar: {
      toggleSidebar: "Toggle sidebar",
      checkForUpdates: "Check for updates",
      checkingForUpdates: "Checking for updates…",
      updateAvailable: "Update available",
      settings: "Settings",
      minimize: "Minimize",
      maximize: "Maximize",
      close: "Close",
      minimizeWindow: "Minimize window",
      maximizeWindow: "Maximize window",
      closeWindow: "Close window",
      splitDirection: "Toggle split direction",
      /** Tooltip — reads as where a click will take the layout, not the current state. */
      splitDirectionTooltip: (split: "horizontal" | "vertical"): string =>
        split === "horizontal"
          ? "Switch to left / right layout"
          : "Switch to top / bottom layout",
      agent: {
        connected: "Agent connected",
        running: "Agent active",
        disabled: "Agent connected, MCP off",
        finishing: "MCP off, agent finishing",
      },
    },
  },
  envs: {
    editor: {
      title: "Environments",
      description:
        "Pick an environment to edit its name, color, and variables. Changes save automatically.",
      listLabel: "Environments",
      newEnvironmentAria: "New environment",
      newEnvironmentRow: "New environment",
      noEnvironments: "No environments",
      noEnvironmentsHint: "Add an environment to get started.",
      addEnvironment: "Add environment",
      notSavedMark: "Not saved",
      nameLabel: "Environment name",
      namePlaceholder: "e.g. prod",
      nameEmpty: "Name is required",
      nameTaken: "An environment with this name already exists",
      notFound: "The environment no longer exists. Reopen the editor to refresh the list.",
      renameAria: "Rename environment",
      applyRenameAria: "Apply name",
      cancelRenameAria: "Cancel rename",
      colorAria: "Environment color",
      closeAria: "Close",
      variableCount: (total: number): string =>
        total === 1 ? "1 variable" : `${total} variables`,
      filterCount: (shown: number, total: number): string =>
        `${shown} of ${total === 1 ? "1 variable" : `${total} variables`}`,
      searchAria: "Search keys",
      searchPlaceholder: "Search keys…",
      clearSearch: "Clear search",
      sortTrigger: (label: string): string => `Sort: ${label}`,
      sort: {
        "name-asc": "Name A–Z",
        "name-desc": "Name Z–A",
        oldest: "Oldest first",
        newest: "Newest first",
      },
      variableHeader: "Variable",
      valueHeader: "Value",
      actionsHeader: "Actions",
      keyLabel: "Variable name",
      keyPlaceholder: "VARIABLE_NAME",
      valuePlaceholder: "Value",
      emptyValue: "empty",
      addVariable: "Add variable",
      commitDraftAria: "Add variable",
      cancelDraftAria: "Cancel adding variable",
      deleteVariableAria: (key: string): string =>
        `Delete variable ${key || "(unnamed)"}`,
      deleteVariableTooltip: "Delete variable",
      emptyEnvTitle: "No variables yet",
      emptyEnvHint: "Add a variable to get started.",
      noMatches: "No matching keys",
      noMatchesHint: "Try another search or clear the filter.",
      keyEmpty: "Key is required",
      keyDuplicate: "Duplicate key",
      statusSaving: "Saving…",
      statusSaved: "Saved",
      statusNotSaved: "Not saved",
      statusFixFields: "Fix the highlighted fields",
      saveFailed: "Couldn't write the environment file",
      saveFailedKept: "Couldn't save changes. Your edits are kept here.",
      deleteFailed: "Couldn't delete the environment",
      retry: "Retry",
      delete: "Delete",
      deleteEnvironmentAria: "Delete environment",
      done: "Done",
      cancel: "Cancel",
      create: "Create",
      creating: "Creating…",
      deleted: (key: string): string =>
        key ? `${key} deleted` : "Variable deleted",
      undo: "Undo",
      dismissUndo: "Dismiss",
      discardNewTitle: "Discard this new environment?",
      discard: "Discard",
      keepEditing: "Keep editing",
      cleanupFailed:
        "Couldn't remove a partly saved environment. Check the environment list.",
      confirmDeleteTitle: (name: string): string => `Delete "${name}"?`,
      confirmDeleteBody: (total: number): string =>
        `This will delete the environment and its ${total === 1 ? "1 variable" : `${total} variables`}.`,
      confirmDeleteAction: "Delete environment",
      deleting: "Deleting…",
    },
    colors: {
      gray: "Gray",
      coral: "Coral",
      orange: "Orange",
      yellow: "Yellow",
      green: "Green",
      teal: "Teal",
      cyan: "Cyan",
      blue: "Blue",
      indigo: "Indigo",
      purple: "Purple",
      pink: "Pink",
      brown: "Brown",
    },
  },
  settings: {
    title: "Settings",
    subtitle: "Preferences persist locally. Restart not required.",
    sections: {
      appearance: "Appearance",
      history: "History",
      network: "Network",
      mcp: "MCP",
      keyboard: "Keyboard",
      importExport: "Import / Export",
      about: "About",
    },
    importExport: {
      exportHint: "Save all collections and environments to a JSON file.",
      importHint: "Choose a Handshaker export or select Postman JSON and ZIP files together. Nothing is deleted.",
    },
    history: {
      group: "Call history",
      confirmClear: "Confirm before clearing",
      confirmClearHint:
        "Ask before Clear history deletes every recorded call on this device.",
    },
    network: {
      timeoutsGroup: "Timeouts",
      requestDeadline: "Request deadline",
      /** Two-phase rule (spec "Deadline and cancel"): Open → connected, Half-close → stream start. */
      requestDeadlineHint:
        "Per-request deadline. Bounds connecting, and how long the server may take to answer once the client has finished sending; an open stream has no deadline.",
      seconds: "s",
      messageSizeGroup: "Message size",
      maxMessageSize: "Max message size",
      maxMessageSizeHint:
        "Largest gRPC response accepted; bigger replies are rejected.",
      unlimited: "Unlimited",
      unlimitedHint: "No limit — guards nothing against very large replies.",
    },
    mcp: {
      tab: "Settings",
      enableTitle: "Enable MCP",
      enableHint: "Agents can view and edit all collections. Only selected requests can run.",
      allowDeletion: "Allow deletion",
      deletionHint: "Agents can delete collections, folders, requests, variables and links.",
      environments: "Allowed environments",
      environmentsEmpty: "No environments yet.",
      requests: "Allowed requests",
      requestsEmpty: "No saved requests yet.",
      selectAll: "Select all",
      clear: "Clear",
      limits: "Limits & redaction",
      timeout: "Default timeout",
      timeoutHint: "Used when an agent does not pass its own timeout.",
      seconds: "s",
      maxBody: "Max response body",
      maxBodyHint: "Larger bodies are truncated before the agent sees them.",
      kib: "KiB",
      headers: "Extra redacted headers",
      headersHint:
        "Comma or newline separated. Hidden in addition to the built-in sensitive headers.",
      headersPlaceholder: "X-Custom-Token",
      connection: "Connection",
      connectionHint:
        "Paste this into .cursor/mcp.json. Keep Handshaker open. Permission changes apply on the next call.",
      copy: "Copy MCP config",
      copied: "Copied",
      copyFailed: "Couldn't copy",
      snippetLabel: "Cursor MCP config",
      allowRequest: "Allow in MCP",
      allowRequestHint: "Agents can list and send this saved request.",
      unsaved: "Save this request before allowing it in MCP.",
      disabledNote: "MCP is currently turned off.",
      openSettings: "Open MCP settings",
      badge: "MCP",
      loadFailed: "Couldn't load MCP settings.",
      saveFailed: "Couldn't save MCP settings.",
      unreadable: mcpSettingsUnreadable,
      recovery: "Restart Handshaker to recover the pending catalog change. MCP is paused until then.",
      loading: "Loading MCP settings…",
    },
  },
  history: {
    dock: {
      title: "History",
      titleWithCount: (n: number) => `History · ${n}`,
      loading: "Loading history…",
      loadFailed: "Couldn't load call history.",
      empty: "Calls you send from the editor appear here.",
      emptyFiltered: "No calls match the filter.",
    },
    filter: {
      label: "Filter call history",
      placeholder: "Filter by service, method, address or status",
      chipsLabel: "Show calls",
    },
    clear: {
      button: "Clear history",
      title: "Clear call history?",
      description:
        "Every recorded call is deleted from this device. This cannot be undone. Collections, environments, and saved requests stay.",
    },
    chip: { all: "All", ok: "OK", failed: "Failed" },
    column: {
      time: "Time",
      method: "Method",
      status: "Status",
      elapsed: "Elapsed",
      address: "Address",
    },
    row: {
      openLabel: (method: string, time: string) =>
        `Open ${method} from ${time}`,
      rerunLabel: (method: string) => `Re-run ${method}`,
      agent: (client: string) => `Agent · ${client}`,
    },
    status: { cancelled: "Cancelled" },
    detail: {
      rerun: "Re-run",
      request: "Request",
      metadata: "Metadata",
      noMetadata: "No metadata",
      response: "Response",
      messages: "Messages",
      headers: "Headers",
      trailers: "Trailers",
      notRecorded: "Not recorded",
      noneReceived: "None received",
      noBody: "No response body",
      bodyOmitted: (size: string) => `Response body not kept (${size})`,
      messagesOmitted: (n: number) => `${n} earlier messages not kept`,
      messageBodyOmitted: "Body not kept",
      loading: "Loading call…",
      unavailable: "This call's details are no longer available.",
    },
    notice: {
      originMissing:
        "The saved request this call came from no longer exists. It opened as an unsaved draft.",
    },
    toast: {
      unavailable: "This call's details are no longer available.",
      recordFailed: "Couldn't save this call to history.",
      clearFailed: "Couldn't clear call history.",
    },
  },
  http: {
    draft: { newRequest: "New HTTP request" },
    importReview: {
      title: "Review this imported request to enable sending",
      multipart: "Multipart text fields became URL-encoded form fields. File uploads were omitted.",
      ntlm: "NTLM credentials were omitted. Choose a supported method in Auth.",
      confirm: "Mark as reviewed",
    },
    addressBar: {
      method: "HTTP method",
      url: "Request URL",
      urlPlaceholder: "{{baseUrl}}/users or https://api.example.com/users",
    },
    tabs: { params: "Params", headers: "Headers", body: "Body", auth: "Auth" },
    auth: {
      inherit: "Inherit from collection",
      none: "This request sends no auth.",
      notInCollection:
        "This request is not in a collection, so inherit sends no auth.",
      hasNoAuth: (collection: string) => `${collection} has no auth.`,
      applies: (scheme: string, collection: string) =>
        `${scheme} from ${collection}.`,
    },
    body: {
      modeLabel: "Body type",
      mode: { none: "None", json: "JSON", text: "Text", form: "Form" },
      none: "This request has no body.",
    },
    response: {
      tabs: { body: "Body", headers: "Headers" },
      idleTitle: "Awaiting first request",
      idleDesc: "Hit Send. Status, headers and body will appear here.",
      body: {
        empty: "Empty body",
        binary: "Binary body, not shown",
        tooLarge: (limit: string) =>
          `Body is over the ${limit} limit, not shown`,
        omitted: "Body not kept in history",
      },
    },
    history: {
      params: "Params",
      headers: "Request headers",
      body: "Request body",
      noParams: "No params",
      noHeaders: "No headers",
    },
    /** Never echoes the URL: once resolved it can carry secrets. */
    urlProblem: (p: UrlProblemIpc): string => {
      switch (p.type) {
        case "missing_scheme":
          return "Invalid URL: start it with http:// or https://";
        case "unsupported_scheme":
          return `Invalid URL: ${p.scheme}:// is not supported, use http:// or https://`;
        case "malformed":
          return `Invalid URL: ${p.reason}`;
      }
    },
  },
} as const;
