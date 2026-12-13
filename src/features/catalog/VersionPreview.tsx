import { useEffect, useMemo, useState } from "react";
import { toast } from "sonner";
import { ChevronDown } from "lucide-react";
import { Button } from "@/components/ui/button";
import { DialogFooter } from "@/components/ui/dialog";
import type {
  CollectionIpc,
  CollectionVersionIpc,
  ItemIpc,
  RestorePreviewIpc,
  RestoreSelectionIpc,
} from "@/ipc/bindings";
import { collectionHistory } from "@/ipc/collectionHistory";
import { messages } from "@/lib/messages";
import { notifyCollectionRestore } from "./catalogSync";
import { pathNamesToItem } from "./treeNav";
import {
  changeLabel,
  displayNames,
  historyError,
  summary,
  timestamp,
  versionTitle,
} from "./versionPresentation";

const m = messages.catalog.versions;
function RestoreSelect(props: React.ComponentPropsWithoutRef<"select">) {
  return (
    <span className="relative mt-1 block">
      <select
        {...props}
        className="h-8 w-full appearance-none truncate rounded-md border bg-background pl-2 pr-8 text-sm text-foreground focus-visible:ring-2 focus-visible:ring-ring dark:[color-scheme:dark] [&_option]:bg-background"
      />
      <ChevronDown
        aria-hidden
        className="pointer-events-none absolute right-2 top-1/2 size-4 -translate-y-1/2"
      />
    </span>
  );
}

interface Props {
  version: CollectionVersionIpc;
  root?: CollectionIpc;
  busy: boolean;
  setBusy: (busy: boolean) => void;
  onBack: () => void;
  onClose: () => void;
}

function folderOptions(items: ItemIpc[], path = ""): React.ReactNode[] {
  return items.map((item) =>
    item.type === "folder"
      ? [
          <option value={item.id} key={item.id}>
            {path + item.name}
          </option>,
          ...folderOptions(item.items, path + item.name + " / "),
        ]
      : null,
  );
}

export function VersionPreview({
  version,
  root,
  busy,
  setBusy,
  onBack,
  onClose,
}: Props) {
  const deleted = version.deleted.filter(
    (item) => item.collection_id === root?.id,
  );
  const [item, setItem] = useState<(typeof deleted)[number] | null>(
    deleted[0] ?? null,
  );
  const [destination, setDestination] = useState("");
  const names = displayNames(deleted);
  const original =
    item && root && pathNamesToItem([root], item.parent_id ?? root.id);
  const needsParent = !!item && !original;
  const parent = needsParent
    ? destination === root?.id
      ? null
      : destination
    : (item?.parent_id ?? null);
  const [result, setResult] = useState<{
    selection: RestoreSelectionIpc;
    preview: RestorePreviewIpc;
  } | null>(null);
  const [error, setError] = useState("");
  const [warning, setWarning] = useState("");
  const [refresh, setRefresh] = useState(0);

  const selection = useMemo(
    (): RestoreSelectionIpc | null =>
      parent === ""
        ? null
        : {
            version_id: version.id,
            item_id: item?.id ?? null,
            parent_id: parent,
          },
    [version.id, item, parent],
  );

  // A token belongs to one exact selection. A late reply cannot authorize a different choice.
  const preview = result?.selection === selection ? result.preview : null;
  useEffect(() => {
    if (!selection) return;
    let active = true;
    setError("");
    collectionHistory.preview(selection).then(
      (value) => {
        if (active) setResult({ selection, preview: value });
      },
      (err) => {
        if (active) setError(historyError(err, m.previewFailed));
      },
    );
    return () => {
      active = false;
    };
  }, [selection, refresh]);

  async function restore() {
    if (busy || !preview || preview.unchanged || !selection) return;
    setBusy(true);
    try {
      await collectionHistory.restore(selection, preview.token);
      if (!selection.item_id)
        await notifyCollectionRestore(preview.targets.map((t) => t.id));
      toast.success(m.restored);
      onClose();
    } catch (err) {
      setResult(null);
      setWarning(historyError(err, m.restoreFailed));
      setRefresh((n) => n + 1);
    } finally {
      setBusy(false);
    }
  }

  const multiple = version.targets.length > 1;
  const total = Object.entries(preview?.counts ?? {}).reduce(
    (n, [kind, count]) => (kind === "grants" ? n : n + (count ?? 0)),
    0,
  );
  const restoring = item
    ? item.folder
      ? m.restoreFolder
      : m.restoreRequest
    : preview?.counts.roots_removed
      ? multiple
        ? m.apply
        : m.removeRoot
      : multiple
        ? m.restoreAll
        : m.restore;
  const destructive =
    !!preview?.counts.roots_removed || !!preview?.counts.removed;

  return (
    <>
      <div className="min-h-0 space-y-4 overflow-y-auto break-words p-5 text-sm">
        <div>
          <div className="font-medium">{versionTitle(version)}</div>
          <span className="text-xs text-muted-foreground">
            {timestamp(version.created_at_ms)}
          </span>
        </div>

        {!!deleted.length && (
          <label className="block text-xs text-muted-foreground">
            {m.choice}
            <RestoreSelect
              disabled={busy}
              value={item?.id ?? ""}
              onChange={(e) => {
                setItem(
                  deleted.find((entry) => entry.id === e.target.value) ?? null,
                );
                setDestination("");
                setWarning("");
                setError("");
              }}
            >
              {deleted.map((entry, index) => (
                <option key={entry.id} value={entry.id}>
                  {m.justItem(names[index])}
                </option>
              ))}
              <option value="">{multiple ? m.all : m.whole}</option>
            </RestoreSelect>
          </label>
        )}
        {original && (
          <p className="font-medium">{m.restoreTo(original.join(" / "))}</p>
        )}
        <p className="text-xs text-muted-foreground">
          {item ? m.itemHint : m.wholeHint}
        </p>
        {needsParent && root && (
          <label className="block text-xs text-muted-foreground">
            {m.missingParent}
            <RestoreSelect
              aria-label={m.destination}
              value={destination}
              disabled={busy}
              onChange={(e) => {
                setDestination(e.target.value);
                setWarning("");
                setError("");
              }}
            >
              <option disabled value="">
                {m.choose}
              </option>
              <option value={root.id}>{root.name}</option>
              {folderOptions(root.items)}
            </RestoreSelect>
          </label>
        )}

        {warning && (
          <p role="alert" className="text-destructive">
            {warning} {m.refreshed}
          </p>
        )}
        {error ? (
          <div role="alert" className="space-y-2 text-destructive">
            <p>{error}</p>
            <Button
              size="xs"
              variant="outline"
              onClick={() => setRefresh((n) => n + 1)}
            >
              {m.retry}
            </Button>
          </div>
        ) : !preview ? (
          selection && <p role="status">{m.previewBusy}</p>
        ) : preview.unchanged ? (
          <p role="status">{m.noChanges}</p>
        ) : (
          <>
            <div className="space-y-1">
              <h3 className="text-xs text-muted-foreground">{m.affected}</h3>
              <p>{displayNames(preview.targets).join(", ")}</p>
            </div>
            <div className="space-y-2">
              <p className="text-xs font-medium">{summary(preview.counts)}</p>
              {total > preview.changes.length && (
                <span className="text-xs text-muted-foreground">
                  {m.truncated(preview.changes.length)}
                </span>
              )}
              {!!preview.changes.length && (
                <ul className="max-h-44 divide-y overflow-y-auto rounded-md border text-xs">
                  {preview.changes.map((change, i) => (
                    <li key={i} className="flex items-start gap-3 px-3 py-1.5">
                      <span className="w-32 shrink-0 text-muted-foreground">
                        {changeLabel(change.kind)}
                      </span>
                      <span className="min-w-0 break-words">{change.name}</span>
                    </li>
                  ))}
                </ul>
              )}
            </div>
            {preview.protected_changes && (
              <p role="alert" className="font-medium text-destructive">
                {m.protected}
              </p>
            )}
            {!!preview.missing_variables.length && (
              <p role="alert">
                {m.missing(preview.missing_variables.join(", "))}
              </p>
            )}
            <div className="space-y-1 text-xs text-muted-foreground">
              {!!preview.counts.grants && (
                <p>{m.grants(preview.counts.grants)}</p>
              )}
              {!!preview.counts.added && <p>{m.revoked}</p>}
              <p>{m.undoHint}</p>
            </div>
          </>
        )}
      </div>
      <DialogFooter className="border-t p-4">
        <Button size="sm" variant="ghost" onClick={onBack} disabled={busy}>
          {m.cancel}
        </Button>
        <Button
          size="sm"
          variant={destructive ? "destructive" : "default"}
          disabled={busy || !preview || preview.unchanged}
          onClick={() => void restore()}
        >
          {restoring}
        </Button>
      </DialogFooter>
    </>
  );
}
