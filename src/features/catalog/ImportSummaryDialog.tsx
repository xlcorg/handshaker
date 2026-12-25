import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
} from "@/components/ui/alert-dialog";
import type { ImportSummaryIpc, PostmanImportIpc } from "@/ipc/bindings";
import { messages } from "@/lib/messages";

const copy = messages.catalog.importDialog;
const m = copy.postman;

function skippedReasons(entry: PostmanImportIpc) {
  const reasons = [
    [m.method, entry.skipped_method],
    [m.body, entry.skipped_body],
    [m.auth, entry.skipped_auth],
    [m.invalid, entry.skipped_invalid],
    [m.variable, entry.skipped_variables],
  ] as const;
  return reasons
    .filter(([, count]) => count > 0)
    .map(([label, count]) => `${label} (${count})`)
    .join(" · ");
}

function PostmanPreview({ summary, blocked }: { summary: ImportSummaryIpc; blocked: boolean }) {
  const entries = summary.postman;
  const existing = summary.collections_existing + summary.environments_existing;
  const totals = entries.reduce(
    (sum, entry) => ({
      requests: sum.requests + entry.requests,
      grpc: sum.grpc + entry.grpc_requests,
      review: sum.review + entry.review_requests,
      variables: sum.variables + entry.variables,
      skippedRequests:
        sum.skippedRequests +
        entry.skipped_method +
        entry.skipped_body +
        entry.skipped_auth +
        entry.skipped_invalid,
      skippedVariables: sum.skippedVariables + entry.skipped_variables,
    }),
    { requests: 0, grpc: 0, review: 0, variables: 0, skippedRequests: 0, skippedVariables: 0 },
  );
  return (
    <AlertDialogDescription asChild>
      <div className="grid w-full min-w-0 gap-3">
        <div>
          <p className="font-medium text-foreground">
            {blocked ? m.empty : m.totals(summary.collections_total, summary.environments_total)}
          </p>
          {!blocked && <p>{m.counts(totals.requests, totals.grpc, totals.variables)}</p>}
          {totals.review > 0 && (
            <p className="text-warn">{m.review(totals.review)}. {m.reviewHint}</p>
          )}
          {totals.skippedRequests + totals.skippedVariables > 0 && (
            <p className="text-warn">{m.skippedTotals(totals.skippedRequests, totals.skippedVariables)}</p>
          )}
        </div>
        <ul
          tabIndex={0}
          aria-label={m.sources}
          className="max-h-44 divide-y overflow-y-auto rounded-md border text-xs scroll-thin"
        >
          {entries.map((entry, index) => {
            const skipped = skippedReasons(entry);
            const excluded = !!skipped && !entry.requests && !entry.variables;
            return (
              <li key={index} className="space-y-0.5 px-3 py-2">
                <div className="flex items-start justify-between gap-2">
                  <span className="min-w-0 font-medium text-foreground [overflow-wrap:anywhere]">
                    {entry.name}
                  </span>
                  <span className="shrink-0">
                    {m.kinds[entry.kind]}
                    {excluded ? ` · ${m.skipped}` : entry.existing && ` · ${m.update}`}
                  </span>
                </div>
                {entries.length > 1 && !excluded && (
                  <p>{m.counts(entry.requests, entry.grpc_requests, entry.variables)}</p>
                )}
                {entries.length > 1 && entry.review_requests > 0 && (
                  <p className="text-warn">{m.review(entry.review_requests)}</p>
                )}
                {skipped && <p className="text-warn">{skipped}</p>}
              </li>
            );
          })}
        </ul>
        <div className="space-y-1 text-xs">
          {entries.some((entry) => entry.has_scripts) && <p>{m.scripts}</p>}
          {!blocked && entries.some((entry) => entry.kind === "globals") && <p>{m.globals}</p>}
          {existing > 0 && <p className="text-foreground">{m.merge(existing)}</p>}
          {!blocked && <p>{m.plaintext}</p>}
        </div>
      </div>
    </AlertDialogDescription>
  );
}

export interface ImportSummaryDialogProps {
  open: boolean;
  summary: ImportSummaryIpc | null;
  onConfirm: () => void;
  onCancel: () => void;
}

export function ImportSummaryDialog({ open, summary, onConfirm, onCancel }: ImportSummaryDialogProps) {
  const postman = !!summary && summary.postman.length > 0;
  const blocked = postman && summary.collections_total + summary.environments_total === 0;
  return (
    <AlertDialog
      open={open}
      onOpenChange={(o) => {
        if (!o) onCancel();
      }}
    >
      <AlertDialogContent className="max-h-[90vh] overflow-y-auto">
        <AlertDialogHeader className="min-w-0">
          <AlertDialogTitle>{postman ? m.title : copy.title}</AlertDialogTitle>
          {postman ? (
            <PostmanPreview summary={summary} blocked={blocked} />
          ) : (
            <AlertDialogDescription>
              {summary &&
                copy.body(
                  summary.collections_total,
                  summary.environments_total,
                  summary.collections_existing + summary.environments_existing,
                )}
            </AlertDialogDescription>
          )}
        </AlertDialogHeader>
        <AlertDialogFooter>
          <AlertDialogCancel onClick={onCancel}>{copy.cancel}</AlertDialogCancel>
          <AlertDialogAction disabled={!summary || blocked} onClick={onConfirm}>
            {copy.confirm}
          </AlertDialogAction>
        </AlertDialogFooter>
      </AlertDialogContent>
    </AlertDialog>
  );
}
