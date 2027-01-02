import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useEditBuffer } from "@/features/edit/useEditBuffer";
import { Layers, X, AlignLeft, Lock, KeyRound, Braces, Bookmark, Send } from "lucide-react";
import { Button } from "@/components/ui/button";
import { Tooltip } from "@/components/ui/tooltip";
import { cn } from "@/lib/cn";
import { newId } from "@/lib/ids";
import { ipc } from "@/ipc/client";
import type {
  CollectionEditIpc,
  CollectionIpc,
  CollectionLinkIpc,
  ItemIpc,
  RequestTemplateIpc,
  SavedAuthConfigIpc,
  SavedRequestIpc,
} from "@/ipc/bindings";
import { deepEqual, editKey, readTarget, useCatalogEdits, type EditValue, type SaveStatus } from "../catalogEdits";
import { flattenRequests } from "../palette";
import { COTabs, type COTabItem } from "./COTabs";
import { COBlock } from "./COBlock";
import { CollectionTitle } from "./CollectionTitle";
import { DescriptionBlock } from "./DescriptionBlock";
import { VariablesBlock, type VarRow } from "./VariablesBlock";
import { QuickLinksStrip } from "./QuickLinksStrip";
import { HeaderLinks } from "./HeaderLinks";
import type { LinkRow } from "./linkTarget";
import { useLinksPlacement } from "../uiState";
import { TlsBlock } from "./TlsBlock";
import { SavedAuthEditor } from "./SavedAuthEditor";
import { usageLabel } from "./usage";
import { resolveKey } from "@/features/workflow/resolveKey";
import { useActiveWorkflow } from "@/features/workflow/store";
import { useEnvRevision } from "@/features/envs/envRevision";
import { useActiveEnvVars } from "@/features/envs/useActiveEnvVars";
import { buildVarCandidates } from "@/features/vars/candidates";
import { messages } from "@/lib/messages";

const mo = messages.catalog.overview;

function requestTargetOf(t: RequestTemplateIpc): string {
  return t.protocol === "http" ? `${t.method} ${t.url_template}` : `${t.service}.${t.method}`;
}

function countFolders(items: ItemIpc[]): number {
  return items.reduce((n, it) => (it.type === "folder" ? n + 1 + countFolders(it.items) : n), 0);
}

type Variables = CollectionIpc["variables"];

type Entry = Variables[number];

function entriesToRows(vars: Variables): EditedVarRow[] {
  return vars.map((entry) => ({ id: newId(), k: entry[0], v: entry[1], kept: entry }));
}

function linksToRows(links: CollectionLinkIpc[] | undefined): LinkRow[] {
  return (links ?? []).map((l) => ({ id: newId(), name: l.name, url: l.url }));
}

/** Drop the blank row an "Add link" click seeds — it isn't a link until it has content. */
function rowsToLinks(rows: LinkRow[]): CollectionLinkIpc[] {
  return rows
    .filter((r) => r.name.trim() || r.url.trim())
    .map((r) => ({ name: r.name, url: r.url }));
}

/** `kept` is the entry that stands in while the row has no unique name, so only the remove
 *  button drops a saved variable. */
type EditedVarRow = VarRow & { kept?: Entry };

/** Which rows have a name of their own. A kept entry holds its name, so another row that
 *  takes the name waits as well. */
function completeRows(rows: EditedVarRow[]): boolean[] {
  const names = rows.map((r) => r.k.trim());
  const complete = names.map((k) => k !== "");
  const taken = (i: number) =>
    rows.some(
      (r, j) =>
        j !== i && (names[j] === names[i] || (!complete[j] && r.kept?.[0].trim() === names[i])),
    );
  // A row that has to wait holds its own kept name, which can make another row wait.
  for (;;) {
    const i = names.findIndex((_, row) => complete[row] && taken(row));
    if (i < 0) return complete;
    complete[i] = false;
  }
}

/** The entry to save for each row, undefined for a row that has none. */
function entriesOf(rows: EditedVarRow[]): (Entry | undefined)[] {
  const complete = completeRows(rows);
  return rows.map((r, i) => (complete[i] ? [r.k.trim(), r.v] : r.kept));
}

/** Carry each row's kept entry over to `next`. Its value follows the row, but its name
 *  changes only with a save: until then the saved name stays reserved for the row, so kept
 *  names never repeat. A new row takes its first name once the user edits something else,
 *  unless another row keeps that name. */
function keepComplete(next: VarRow[], prev: EditedVarRow[], sent: Variables): EditedVarRow[] {
  const entries = entriesOf(prev);
  const wasSent = deepEqual(entries.filter((entry) => entry !== undefined), sent);
  const keptNames = prev.map((r) => r.kept?.[0].trim());
  return next.map((row) => {
    const i = prev.findIndex((p) => p.id === row.id);
    if (i < 0) return row;
    const { k, kept } = prev[i];
    const name = entries[i]?.[0].trim();
    const ownsName = kept ? name === keptNames[i] : row.k === k && !keptNames.includes(name);
    return { ...row, kept: wasSent || ownsName ? entries[i] : kept };
  });
}

function rowsToVariables(rows: EditedVarRow[]): Variables {
  return entriesOf(rows).filter((entry) => entry !== undefined);
}

/** True when some input has no place in the saved variables. */
function isIncomplete(rows: EditedVarRow[]): boolean {
  const complete = completeRows(rows);
  return rows.some((r, i) => !complete[i] && (r.k.trim() || r.v || r.kept));
}

const FIELDS = ["name", "description", "tls", "auth", "variables", "links"] as const;
type OverviewField = (typeof FIELDS)[number];

const STATUS_ORDER: readonly SaveStatus[] = ["conflict", "failed", "saving", "incomplete", "saved"];

/** The edit sessions of one open collection. A setting nobody is editing follows the
 *  tree, and its `seed` changes with the saved value. */
function useCollectionEdits(collection: CollectionIpc) {
  const edits = useCatalogEdits();
  const keyOf = (field: OverviewField) => editKey({ collectionId: collection.id, field });
  const opened = useRef(collection);
  opened.current = collection;

  useEffect(() => {
    const targets = FIELDS.map((field) => ({ collectionId: collection.id, field }));
    for (const target of targets) edits.open(target, readTarget([opened.current], target)!);
    return () => targets.forEach((target) => edits.close(editKey(target)));
  }, [edits, collection.id]);

  const edited = FIELDS.map(keyOf).filter((key) => edits.session(key)?.edited);
  const statuses = edited.map((key) => edits.status(key));
  return {
    valueOf<F extends OverviewField>(field: F) {
      const key = keyOf(field);
      const busy = ["saving", "failed", "conflict"].includes(edits.status(key));
      const target = { collectionId: collection.id, field };
      const value = busy ? edits.session(key)!.latest : readTarget([collection], target);
      return value as Extract<CollectionEditIpc, { field: F }>["next"];
    },
    seedOf: (field: OverviewField) => `${collection.id}/${edits.session(keyOf(field))?.seed ?? 0}`,
    sentVariables: () => (edits.sent(keyOf("variables")) ?? []) as Variables,
    save: (field: OverviewField, next: EditValue, options?: Parameters<typeof edits.edit>[2]) =>
      edits.edit(keyOf(field), next, options),
    flush: () => void edits.flush(),
    reload: () => void edits.reload(edited.filter((key) => edits.session(key)?.stopped)),
    /** Null until something was edited. */
    status: STATUS_ORDER.find((s) => statuses.includes(s)) ?? null,
  };
}

export interface CollectionOverviewProps {
  collection: CollectionIpc;
  /** Open a saved request in Focus (caller binds origin + handles dirty-confirm). */
  onSelectRequest: (collectionId: string, req: SavedRequestIpc) => void;
  onClose: () => void;
}

/** Main-area collection panel: Overview / Authorization / Variables (spec §8, single-auth). */
export function CollectionOverview({ collection, onSelectRequest, onClose }: CollectionOverviewProps) {
  const [tab, setTab] = useState("overview");
  const edits = useCollectionEdits(collection);
  const [varRows, setVarRows] = useEditBuffer<Variables, EditedVarRow[]>(
    edits.seedOf("variables"),
    edits.valueOf("variables"),
    entriesToRows,
  );
  const [linkRows, setLinkRows] = useEditBuffer(edits.seedOf("links"), edits.valueOf("links"), linksToRows);
  const name = edits.valueOf("name");
  const tls = edits.valueOf("tls");

  const hits = useMemo(() => flattenRequests([collection]), [collection]);
  const total = hits.length;
  const folders = countFolders(collection.items);
  const varCount = varRows.filter((r) => r.k.trim()).length;

  const tabs: COTabItem[] = [
    { value: "overview", label: mo.tabs.overview },
    { value: "auth", label: mo.tabs.auth },
    { value: "variables", label: mo.tabs.variables, hint: varCount || null },
  ];

  // Explicit actions save at once. Typed settings wait for the typing delay.
  const persistName = (input: string, base: string) => {
    const next = input.trim();
    if (next) edits.save("name", next, { now: true, base });
  };
  const persistDesc = (text: string, base: string | null) =>
    edits.save("description", text.trim() || null, { now: true, base });
  const persistTls = (next: { enabled: boolean; skipVerify: boolean }) =>
    edits.save("tls", { default_tls: next.enabled, skip_tls_verify: next.skipVerify }, { now: true });
  const persistAuth = (config: SavedAuthConfigIpc) => edits.save("auth", config);
  // Only removing a UI row indicates delete intent.
  const persistLinks = (rows: LinkRow[]) =>
    edits.save("links", rowsToLinks(rows), { explicitDelete: rows.length < linkRows.length });
  const persistVars = (rows: EditedVarRow[]) =>
    edits.save("variables", rowsToVariables(rows), {
      explicitDelete: rows.length < varRows.length,
      incomplete: isIncomplete(rows),
    });

  const activeWf = useActiveWorkflow();
  // Bumped when an env is saved — the preview resolves against the active env via the
  // backend (env_vars: null), so editing the active env's vars (without renaming it)
  // is otherwise invisible to resolveKey and the preview would go stale.
  const envRevision = useEnvRevision();
  const varsRecord = useMemo(() => Object.fromEntries(rowsToVariables(varRows)), [varRows]);
  const activeEnvVars = useActiveEnvVars();
  const varCandidates = useMemo(
    () => buildVarCandidates(activeEnvVars, varsRecord),
    [activeEnvVars, varsRecord],
  );
  // Unsaved editor rows overlay the stored collection vars; env = active env (backend resolves it).
  const resolveRow = useCallback(
    (t: string) =>
      ipc.varsResolve(t, { collection_id: null, collection_vars: varsRecord, env_vars: null }),
    [varsRecord],
  );
  const previewKey = resolveKey({
    collectionId: collection.id,
    envName: activeWf.envName,
    envRevision,
    unsavedVars: varsRecord,
  });

  // Stamp for relative "last used" labels. Recomputed each render; the list re-renders
  // when the in-memory tree changes (e.g. a Send optimistically bumps usage), so the
  // count/time refresh live without a reload.
  const now = Date.now();

  // Global preference: quick-links as a strip below the header, or inline in the header.
  const linksPlacement = useLinksPlacement();
  const onLinksChange = (next: LinkRow[]) => {
    setLinkRows(next);
    persistLinks(next);
  };

  return (
    <div className="relative flex min-h-0 flex-1 flex-col overflow-hidden bg-background">
      {/* header */}
      <div className="flex h-12 flex-none items-center gap-3 border-b border-border px-4">
        <Layers size={15} className="flex-none text-muted-foreground" />
        <CollectionTitle
          key={collection.id}
          name={name}
          onRename={persistName}
        />
        <span className="truncate text-[11px] text-muted-foreground/55">
          {mo.counts(folders, total)}
        </span>
        {/* Header variant: chips inline after the counters, overflow collapsing to "+N". */}
        {linksPlacement === "header" && (
          <HeaderLinks
            rows={linkRows}
            onChange={onLinksChange}
            resolveUrl={resolveRow}
            resolveKey={previewKey}
            variables={varCandidates}
          />
        )}
        <div className="ml-auto flex flex-none items-center gap-2">
          {edits.status && (
            <span role="status" data-testid="overview-save-status" className="text-[11px] text-muted-foreground">
              {messages.catalog.edits.status[edits.status]}
            </span>
          )}
          {(edits.status === "failed" || edits.status === "conflict") && (
            <Button size="xs" variant="outline" onClick={edits.reload}>
              {messages.catalog.edits.reload}
            </Button>
          )}
          <Tooltip content={mo.close}>
            <Button variant="ghost" size="icon-sm" aria-label="close-overview" onClick={onClose}>
              <X size={14} />
            </Button>
          </Tooltip>
        </div>
      </div>

      {/* Strip variant (default): a slim row of chips on every tab, above the tab bar. Editing
          is behind the pencil / empty-state ghost chip (a dialog), not inline in the body. */}
      {linksPlacement === "strip" && (
        <QuickLinksStrip
          rows={linkRows}
          onChange={onLinksChange}
          resolveUrl={resolveRow}
          resolveKey={previewKey}
          variables={varCandidates}
        />
      )}

      <COTabs
        value={tab}
        onChange={(next) => {
          edits.flush();
          setTab(next);
        }}
        items={tabs}
      />

      {/* body */}
      <div className="scroll-thin min-h-0 flex-1 overflow-auto">
        {/* Variables is a key/value table that benefits from width (long values, JWTs) —
            same reasoning as the Edit Environment dialog (max-w 960px); Overview/Auth stay
            a comfortable reading column at 680px. */}
        <div
          className={cn(
            "mx-auto px-5 py-6",
            tab === "variables" ? "max-w-[min(90vw,960px)]" : "max-w-[680px]",
          )}
        >
          {tab === "overview" && (
            <div className="flex flex-col gap-7">
              <COBlock
                icon={<AlignLeft size={15} />}
                title={mo.description.title}
                desc={mo.description.desc}
              >
                <DescriptionBlock
                  key={collection.id}
                  text={edits.valueOf("description")}
                  onChange={persistDesc}
                />
              </COBlock>

              <COBlock
                icon={<Lock size={15} />}
                title={mo.tls.title}
                desc={mo.tls.desc}
              >
                <TlsBlock
                  enabled={tls.default_tls}
                  skipVerify={tls.skip_tls_verify}
                  onChange={persistTls}
                />
              </COBlock>

              {total > 0 && (
                <COBlock
                  icon={<Bookmark size={15} />}
                  title={mo.requests.title}
                  desc={mo.requests.desc}
                >
                  <div className="overflow-hidden rounded-md border border-border">
                    {hits.map((h) => (
                      <button
                        key={h.request.id}
                        type="button"
                        onClick={() => onSelectRequest(collection.id, h.request)}
                        className="group flex h-9 w-full items-center gap-2.5 border-b border-border/40 px-3 text-left transition-colors hover:bg-accent/50"
                      >
                        <span
                          className="truncate text-[12.5px] text-foreground/90"
                          style={{ maxWidth: "45%" }}
                        >
                          {h.request.name}
                        </span>
                        <span className="hidden truncate font-mono text-[10px] text-muted-foreground/55 md:inline">
                          {requestTargetOf(h.request.template)}
                        </span>
                        <span
                          className={cn(
                            "ml-auto flex-none whitespace-nowrap font-mono text-[10px] tabular-nums",
                            h.request.use_count > 0 ? "text-muted-foreground/70" : "text-muted-foreground/30",
                          )}
                          title={
                            h.request.last_used_at != null
                              ? mo.requests.lastUsed(new Date(h.request.last_used_at).toLocaleString())
                              : undefined
                          }
                        >
                          {usageLabel(h.request.use_count, h.request.last_used_at, now)}
                        </span>
                        <Send
                          size={11}
                          className="flex-none text-muted-foreground/0 transition-colors group-hover:text-muted-foreground/70"
                        />
                      </button>
                    ))}
                  </div>
                </COBlock>
              )}
            </div>
          )}

          {tab === "auth" && (
            <COBlock
              icon={<KeyRound size={15} />}
              title={mo.auth.title}
              desc={mo.auth.desc}
            >
              <SavedAuthEditor
                value={edits.valueOf("auth")}
                onChange={persistAuth}
                seedKey={edits.seedOf("auth")}
                resolver={resolveRow}
                resolveKey={previewKey}
                variables={varCandidates}
              />
            </COBlock>
          )}

          {tab === "variables" && (
            <COBlock
              icon={<Braces size={15} />}
              title={mo.variables.title}
              desc={mo.variables.desc}
            >
              <VariablesBlock
                rows={varRows}
                onChange={(next) => {
                  const rows = keepComplete(next, varRows, edits.sentVariables());
                  setVarRows(rows);
                  persistVars(rows);
                }}
                resolveRow={resolveRow}
                resolveKey={previewKey}
                variables={varCandidates}
              />
            </COBlock>
          )}
        </div>
      </div>
    </div>
  );
}
