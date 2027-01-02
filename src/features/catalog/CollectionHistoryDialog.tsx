import { useEffect, useState } from "react";
import { ArrowLeft, Bookmark, ChevronRight, GitBranch, History, Plus } from "lucide-react";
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
import type { CollectionIpc, CollectionVersionIpc } from "@/ipc/bindings";
import { collectionHistory } from "@/ipc/collectionHistory";
import { formatByteCount } from "@/lib/grpc-status";
import { messages } from "@/lib/messages";
import { VersionPreview } from "./VersionPreview";
import { catalogEdits } from "./catalogEdits";
import {
  branchContext,
  displayNames,
  historyError,
  isCopy,
  summary,
  timestamp,
  versionTitle,
} from "./versionPresentation";

const m = messages.catalog.versions;
type Page = "list" | "save" | "clear" | CollectionVersionIpc;

interface Props {
  collections: CollectionIpc[];
  onClose: () => void;
}

export function CollectionHistoryDialog({ collections, onClose }: Props) {
  const [versions, setVersions] = useState<CollectionVersionIpc[] | null>(null);
  const [page, setPage] = useState<Page>("list");
  const [error, setError] = useState("");
  const [retry, setRetry] = useState(0);
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    if (page !== "list") return;
    let active = true;
    setError("");
    collectionHistory.list().then(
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
  }, [collections, page, retry]);

  function navigate(next: Page) {
    setError("");
    setPage(next);
  }
  async function mutate(action: { kind: "clear" } | { kind: "save"; label: string }) {
    if (busy) return;
    setBusy(true);
    setError("");
    try {
      if (action.kind === "clear") {
        if (!versions?.length) return;
        await collectionHistory.clear(versions.map((v) => v.id));
        toast.success(m.cleared);
      } else {
        await collectionHistory.save(action.label.trim() || null);
        toast.success(m.saved);
      }
      setVersions(null);
      navigate("list");
    } catch (err) {
      catalogEdits.handleRecovery(err);
      setError(historyError(err, action.kind === "clear" ? m.clearFailed : m.saveFailed));
    } finally {
      setBusy(false);
    }
  }

  const title =
    typeof page === "object"
      ? m.previewTitle
      : {
          list: m.title,
          save: m.save,
          clear: m.clearTitle,
        }[page];
  const back = () => navigate("list");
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
          <div className="flex items-center justify-between gap-2">
            <DialogTitle className="flex items-center gap-2 text-base">
              {page === "list" ? (
                <History className="size-4" />
              ) : (
                <Button variant="ghost" size="icon-xs" aria-label={m.back} disabled={busy} onClick={back}>
                  <ArrowLeft />
                </Button>
              )}
              {title}
            </DialogTitle>
            {page === "list" && (
              <Button size="xs" variant="outline" onClick={() => navigate("save")}>
                <Plus /> {m.save}
              </Button>
            )}
          </div>
          <DialogDescription className={page === "list" ? "text-xs" : "sr-only"}>{m.scope}</DialogDescription>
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
            <div className="min-h-0 overflow-y-auto p-2 text-sm">
              {!versions ? (
                !error && (
                  <p role="status" className="p-3 text-muted-foreground">
                    {m.loading}
                  </p>
                )
              ) : (
                <Timeline versions={versions} onReview={navigate} />
              )}
            </div>
            <div className="flex items-center justify-between gap-4 border-t px-5 py-3 text-xs text-muted-foreground">
              <p>{m.retention}</p>
              {!!versions?.length && (
                <Button size="xs" variant="ghost" onClick={() => navigate("clear")}>
                  {m.clear}
                </Button>
              )}
            </div>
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
            <p className="p-5 text-sm">{m.clearText}</p>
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
          <VersionPreview version={page} onBack={back} onClose={onClose} busy={busy} setBusy={setBusy} />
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
  const catalog = versions.filter((v) => !isCopy(v));
  const copies = versions.filter(isCopy);
  const size = formatByteCount(copies.reduce((sum, v) => sum + v.bytes, 0));
  const context = branchContext(catalog);

  function row(version: CollectionVersionIpc) {
    const { fork, branch } = context(version);
    const names = displayNames(version.targets).join(", ");
    const active = version.current && !version.working_changes;
    return (
      <button
        key={version.id}
        aria-current={version.current || undefined}
        disabled={active}
        onClick={() => onReview(version)}
        className="flex w-full items-center gap-3 rounded-md px-3 py-2.5 text-left enabled:hover:bg-accent focus-visible:bg-accent aria-[current=true]:bg-muted"
      >
        <span className="flex w-4 shrink-0 justify-center text-muted-foreground">
          {version.current ? (
            <span className="size-2 rounded-full bg-primary ring-4 ring-primary/10" />
          ) : fork ? (
            <GitBranch className="size-4" />
          ) : version.kind === "manual" ? (
            <Bookmark className="size-4" />
          ) : version.actor === "agent" ? (
            <AgentMark />
          ) : (
            <History className="size-4" />
          )}
        </span>
        <span className="flex min-w-0 flex-1 flex-col gap-0.5">
          <span className="flex flex-wrap items-center gap-2">
            <span className="truncate font-medium">{versionTitle(version)}</span>
            {version.current && <span className="rounded border bg-background px-1.5 text-xs">{m.current}</span>}
            {version.working_changes && <span className="text-xs text-muted-foreground">{m.modified}</span>}
            {branch && <span className="text-xs text-muted-foreground">{branch}</span>}
          </span>
          {names && (
            <span className="truncate text-xs" title={names}>
              {names}
            </span>
          )}
          <span className="text-xs text-muted-foreground">
            {[timestamp(version.created_at_ms), version.actor === "agent" ? m.agent : m.you, summary(version.counts)]
              .filter(Boolean)
              .join(" · ")}
          </span>
          {fork && (
            <span className="truncate text-xs text-muted-foreground">
              {m.from(versionTitle(fork), timestamp(fork.created_at_ms))}
            </span>
          )}
        </span>
        {!active && <ChevronRight className="size-4 shrink-0 text-muted-foreground" />}
      </button>
    );
  }
  return (
    <>
      {!catalog.length && <p className="p-3 text-muted-foreground">{m.empty}</p>}
      {catalog.map(row)}
      {!!copies.length && (
        <section className="mt-2 border-t">
          <div className="space-y-1 px-3 pt-3 pb-1 text-xs text-muted-foreground">
            <h3 className="font-semibold">{m.copies(size)}</h3>
            <p>{m.copyHint}</p>
          </div>
          {copies.map(row)}
        </section>
      )}
    </>
  );
}
