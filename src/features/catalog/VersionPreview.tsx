import { useEffect, useState } from "react";
import { toast } from "sonner";
import { Button } from "@/components/ui/button";
import { DialogFooter } from "@/components/ui/dialog";
import type { CollectionVersionIpc, RestorePreviewIpc } from "@/ipc/bindings";
import { collectionHistory } from "@/ipc/collectionHistory";
import { messages } from "@/lib/messages";
import { notifyCollectionRestore } from "./catalogSync";
import {
  changeLabel,
  displayNames,
  historyError,
  isCopy,
  summary,
  timestamp,
  versionTitle,
} from "./versionPresentation";

const m = messages.catalog.versions;

interface Props {
  version: CollectionVersionIpc;
  busy: boolean;
  setBusy: (busy: boolean) => void;
  onBack: () => void;
  onClose: () => void;
}

export function VersionPreview({ version, busy, setBusy, onBack, onClose }: Props) {
  const [preview, setPreview] = useState<RestorePreviewIpc | null>(null);
  const [error, setError] = useState("");
  const [warning, setWarning] = useState("");
  const [refresh, setRefresh] = useState(0);
  const copy = isCopy(version);
  const reset = !!preview?.reset;
  // Switching the catalog pointer still matters when two versions have identical data.
  const allowed = preview && (!preview.unchanged || (!copy && !reset));
  const destructive = reset || !!preview?.counts.roots_removed || !!preview?.counts.removed;

  useEffect(() => {
    let active = true;
    setError("");
    collectionHistory.preview(version.id).then(
      (value) => {
        if (active) setPreview(value);
      },
      (err) => {
        if (active) setError(historyError(err, m.previewFailed));
      },
    );
    return () => {
      active = false;
    };
  }, [version.id, refresh]);

  async function restore() {
    if (busy || !preview || !allowed) return;
    setBusy(true);
    try {
      await collectionHistory.restore(version.id, preview.token);
      await notifyCollectionRestore(preview.targets.map((t) => t.id));
      toast.success(copy ? m.restored : reset ? m.resetDone : m.switched);
      onClose();
    } catch (err) {
      setPreview(null);
      setWarning(historyError(err, m.restoreFailed));
      setRefresh((n) => n + 1);
    } finally {
      setBusy(false);
    }
  }

  return (
    <>
      <div className="min-h-0 space-y-4 overflow-y-auto break-words p-5 text-sm">
        <div>
          <div className="font-medium">{versionTitle(version)}</div>
          <span className="text-xs text-muted-foreground">{timestamp(version.created_at_ms)}</span>
        </div>

        {warning && (
          <p role="alert" className="text-destructive">
            {warning} {m.refreshed}
          </p>
        )}
        {error ? (
          <div role="alert" className="space-y-2 text-destructive">
            <p>{error}</p>
            <Button size="xs" variant="outline" onClick={() => setRefresh((n) => n + 1)}>
              {m.retry}
            </Button>
          </div>
        ) : !preview ? (
          <p role="status">{m.previewBusy}</p>
        ) : (
          <>
            {copy || reset ? (
              <p role="alert" className="font-medium">
                {copy ? m.copyWarning : m.resetHint}
              </p>
            ) : (
              <p className="text-muted-foreground">{m.switchHint}</p>
            )}
            {preview.unchanged ? (
              <p role="status">{allowed ? m.identical : m.noChanges}</p>
            ) : (
              <Changes preview={preview} />
            )}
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
          disabled={busy || !allowed}
          onClick={() => void restore()}
        >
          {copy ? m.restoreCopy : reset ? m.reset : m.switchVersion}
        </Button>
      </DialogFooter>
    </>
  );
}

function Changes({ preview }: { preview: RestorePreviewIpc }) {
  const total = Object.entries(preview.counts).reduce(
    (n, [kind, count]) => (kind === "grants" ? n : n + (count ?? 0)),
    0,
  );
  return (
    <>
      <div className="space-y-1">
        <h3 className="text-xs text-muted-foreground">{m.affected}</h3>
        <p>{displayNames(preview.targets).join(", ")}</p>
      </div>
      <div className="space-y-2">
        <p className="text-xs font-medium">{summary(preview.counts)}</p>
        {total > preview.changes.length && (
          <span className="text-xs text-muted-foreground">{m.truncated(preview.changes.length)}</span>
        )}
        {!!preview.changes.length && (
          <ul className="max-h-44 divide-y overflow-y-auto rounded-md border text-xs">
            {preview.changes.map((change, i) => (
              <li key={i} className="flex items-start gap-3 px-3 py-1.5">
                <span className="w-32 shrink-0 text-muted-foreground">{changeLabel(change.kind)}</span>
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
      {!!preview.missing_variables.length && <p role="alert">{m.missing(preview.missing_variables.join(", "))}</p>}
      <div className="space-y-1 text-xs text-muted-foreground">
        {!!preview.counts.grants && <p>{m.grants(preview.counts.grants)}</p>}
        {!!preview.counts.added && <p>{m.revoked}</p>}
      </div>
    </>
  );
}
