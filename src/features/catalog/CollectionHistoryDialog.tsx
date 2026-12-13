import { useEffect, useState } from "react";
import { ArrowLeft, Bookmark, ChevronRight, History, Plus, Trash2 } from "lucide-react";
import { toast } from "sonner";
import { AgentMark } from "@/components/ui/AgentMark";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import type { CollectionIpc, CollectionVersionIpc, VersionTargetIpc } from "@/ipc/bindings";
import { collectionHistory } from "@/ipc/collectionHistory";
import { messages } from "@/lib/messages";
import { VersionPreview } from "./VersionPreview";
import { displayNames, historyError, summary, timestamp, versionTitle } from "./versionPresentation";

const m = messages.catalog.versions;
type Page = "list" | "save" | "clear" | CollectionVersionIpc;

interface Props {
  collectionId: string | null;
  collections: CollectionIpc[];
  onClose: () => void;
}

export function CollectionHistoryDialog({ collectionId, collections, onClose }: Props) {
  const [selected, setSelected] = useState<VersionTargetIpc | null>(null);
  const id = selected?.id ?? collectionId;
  const root = collections.find((c) => c.id === id);
  const [versions, setVersions] = useState<CollectionVersionIpc[] | null>(null);
  const [page, setPage] = useState<Page>("list");
  const [error, setError] = useState("");
  const [retry, setRetry] = useState(0);
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    if (page !== "list") return;
    let active = true;
    setError("");
    collectionHistory.list(id).then(
      (rows) => {
        if (active) setVersions([...rows].sort((a, b) => b.created_at_ms - a.created_at_ms));
      },
      (err) => {
        if (active) setError(historyError(err, m.failed));
      },
    );
    return () => {
      active = false;
    };
  }, [collections, id, page, retry]);

  function navigate(next: Page) {
    setError("");
    setPage(next);
  }
  function openDeleted(target: VersionTargetIpc | null) {
    setSelected(target);
    setVersions(null);
    navigate("list");
  }
  async function mutate(action: { kind: "clear" } | { kind: "save"; label: string }) {
    if (!id || busy) return;
    setBusy(true);
    setError("");
    try {
      if (action.kind === "clear") {
        if (!versions?.length) return;
        await collectionHistory.clear(
          id,
          versions.map((v) => v.id),
        );
        toast.success(m.cleared);
        if (selected) openDeleted(null);
        else onClose();
      } else {
        await collectionHistory.save(id, action.label.trim() || null);
        toast.success(m.saved);
        navigate("list");
      }
    } catch (err) {
      setError(historyError(err, action.kind === "clear" ? m.clearFailed : m.saveFailed));
    } finally {
      setBusy(false);
    }
  }

  const name = root?.name ?? selected?.name ?? versions?.[0]?.targets.find((t) => t.id === id)?.name;
  const title =
    page === "clear"
      ? m.clearTitle
      : page === "save"
        ? m.save
        : typeof page === "object"
          ? m.previewTitle
          : id
            ? m.title
            : m.deleted;
  const targets = new Map<string, VersionTargetIpc & { time: number }>();
  for (const version of versions ?? []) {
    for (const target of version.targets) {
      if (!targets.has(target.id) && (id || target.missing))
        targets.set(target.id, { ...target, time: version.created_at_ms });
    }
  }
  const listed = [...targets.values()];
  const names = displayNames(listed);
  const shared = names.filter((_, i) => listed[i].id !== id);
  const back = () => (page === "list" ? openDeleted(null) : navigate("list"));

  return (
    <Dialog
      open
      onOpenChange={(open) => {
        if (!open && !busy) onClose();
      }}
    >
      <DialogContent
        className="flex max-h-[85vh] flex-col gap-0 overflow-hidden p-0 sm:max-w-xl"
        showCloseButton={!busy}
      >
        <DialogHeader className="flex-none gap-1 border-b px-5 py-4 pr-11">
          <DialogTitle className="flex items-center gap-2 text-base">
            {page !== "list" || selected ? (
              <Button variant="ghost" size="icon-xs" aria-label={m.back} disabled={busy} onClick={back}>
                <ArrowLeft />
              </Button>
            ) : id ? (
              <History className="size-4" />
            ) : (
              <Trash2 className="size-4" />
            )}
            {title}
          </DialogTitle>
          <DialogDescription className="truncate text-xs">{id ? (name ?? m.title) : m.retention}</DialogDescription>
        </DialogHeader>

        {error && (
          <div
            role="alert"
            className="flex items-center justify-between gap-2 break-words px-5 pt-4 text-xs text-destructive"
          >
            {error}
            {page === "list" && (
              <Button size="xs" variant="outline" onClick={() => setRetry((n) => n + 1)}>
                {m.retry}
              </Button>
            )}
          </div>
        )}
        {page === "list" && (
          <>
            {root && (
              <div className="flex items-center justify-between border-b px-5 py-3">
                <span className="flex items-center gap-2 text-sm font-medium">
                  <span className="size-2 rounded-full bg-primary" /> {m.current}
                </span>
                <Button size="xs" variant="outline" onClick={() => navigate("save")}>
                  <Plus /> {m.save}
                </Button>
              </div>
            )}
            <div className="min-h-0 overflow-y-auto p-2 text-sm">
              {!versions ? (
                !error && (
                  <p role="status" className="p-3 text-muted-foreground">
                    {m.loading}
                  </p>
                )
              ) : !versions.length ? (
                <p className="p-3 text-muted-foreground">{id ? m.empty : m.deletedEmpty}</p>
              ) : id ? (
                <Timeline versions={versions} onReview={navigate} />
              ) : (
                listed.map((target, index) => (
                  <button
                    key={target.id}
                    className="flex w-full items-center gap-2 rounded-md p-3 text-left hover:bg-accent focus-visible:bg-accent"
                    onClick={() => openDeleted(target)}
                  >
                    <span className="min-w-0 flex-1 truncate font-medium">{names[index]}</span>
                    <span className="text-xs text-muted-foreground">{timestamp(target.time)}</span>
                    <ChevronRight className="size-4 text-muted-foreground" />
                  </button>
                ))
              )}
            </div>
            {id && (
              <div className="flex items-center justify-between gap-4 border-t px-5 py-3 text-xs text-muted-foreground">
                <p>{m.retention}</p>
                {!!versions?.length && (
                  <Button size="xs" variant="ghost" onClick={() => navigate("clear")}>
                    {m.clear}
                  </Button>
                )}
              </div>
            )}
          </>
        )}

        {page === "save" && (
          <form
            className="space-y-4 p-5"
            onSubmit={(e) => {
              e.preventDefault();
              void mutate({ kind: "save", label: String(new FormData(e.currentTarget).get("label") ?? "") });
            }}
          >
            <Input autoFocus maxLength={100} name="label" aria-label={m.label} placeholder={m.label} disabled={busy} />
            <p className="text-sm text-muted-foreground">{m.saveHint}</p>
            <DialogFooter>
              <Button size="sm" type="button" variant="ghost" onClick={back} disabled={busy}>
                {m.cancel}
              </Button>
              <Button size="sm" type="submit" disabled={busy}>
                {m.save}
              </Button>
            </DialogFooter>
          </form>
        )}
        {page === "clear" && (
          <>
            <div className="space-y-3 overflow-y-auto break-words p-5 text-sm">
              <p>{m.clearText(name ?? id ?? "")}</p>
              {!!shared.length && (
                <p>
                  {m.shared} {shared.join(", ")}
                </p>
              )}
            </div>
            <DialogFooter className="border-t p-4">
              <Button size="sm" variant="ghost" onClick={back} disabled={busy}>
                {m.cancel}
              </Button>
              <Button size="sm" variant="destructive" onClick={() => void mutate({ kind: "clear" })} disabled={busy}>
                {m.clear}
              </Button>
            </DialogFooter>
          </>
        )}
        {typeof page === "object" && (
          <VersionPreview version={page} root={root} onBack={back} onClose={onClose} busy={busy} setBusy={setBusy} />
        )}
      </DialogContent>
    </Dialog>
  );
}

function Timeline({
  versions,
  onReview,
}: {
  versions: CollectionVersionIpc[];
  onReview: (version: CollectionVersionIpc) => void;
}) {
  const legacy = versions.filter((v) => v.kind === "legacy");
  const size = legacy.reduce((sum, v) => sum + v.bytes, 0).toLocaleString(undefined, { style: "unit", unit: "byte" });
  const row = (version: CollectionVersionIpc) => (
    <button
      key={version.id}
      onClick={() => onReview(version)}
      className="flex w-full items-center gap-3 rounded-md px-3 py-2.5 text-left hover:bg-accent focus-visible:bg-accent"
    >
      <span className="flex w-4 justify-center text-muted-foreground">
        {version.kind === "manual" ? (
          <Bookmark className="size-4" />
        ) : version.actor === "agent" ? (
          <AgentMark />
        ) : (
          <History className="size-4" />
        )}
      </span>
      <span className="flex min-w-0 flex-1 flex-col gap-0.5">
        <span className="truncate font-medium">{versionTitle(version)}</span>
        <span className="text-xs text-muted-foreground">
          {[timestamp(version.created_at_ms), version.actor === "agent" ? m.agent : m.you, summary(version.counts)]
            .filter(Boolean)
            .join(" · ")}
        </span>
        {version.kind === "agent" && <span className="text-xs text-muted-foreground">{m.agentHint}</span>}
      </span>
      <ChevronRight className="size-4 shrink-0 text-muted-foreground" />
    </button>
  );
  return (
    <>
      {versions
        .filter((v) => v.kind === "agent")
        .map((v) => (
          <div key={v.id} className="mb-1 border-b pb-1">
            {row(v)}
          </div>
        ))}
      {versions.filter((v) => v.kind !== "agent" && v.kind !== "legacy").map(row)}
      {!!legacy.length && (
        <>
          <div className="space-y-1 px-3 pt-3 pb-1 text-xs text-muted-foreground">
            <h3 className="font-semibold">{m.legacy(size)}</h3>
            <p>{m.legacyHint}</p>
          </div>
          {legacy.map(row)}
        </>
      )}
    </>
  );
}
