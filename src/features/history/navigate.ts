import { toast } from "sonner";
import type { CollectionIpc } from "@/ipc/bindings";
import { workflowStore } from "@/features/workflow/store";
import { recordedDispatch, type BumpUsage } from "@/features/workflow/callLifecycle";
import { patchUiState } from "@/features/catalog/uiState";
import { messages } from "@/lib/messages";
import { planHistoryOpen, recordKind } from "./model";
import { historyStore } from "./store";

export type HistoryIntent = "open" | "rerun";

export interface HistoryNavDeps {
  /** The catalog tree when the guarded action runs. A Save in the discard dialog reloads
   *  the catalog before the action, and the plan has to see that tree. */
  tree: () => readonly CollectionIpc[];
  /** WorkflowApp's `guardedRun`: a dirty unbound draft defers the action to the discard
   *  dialog, and Cancel drops it. */
  guard: (action: () => void) => void;
  /** WorkflowApp's `claimNavigation`: makes this the user's latest request to navigate.
   *  The result tells whether it still is. */
  claim: () => () => boolean;
  /** Close an open collection overview so Focus is visible. */
  revealFocus: () => void;
  bumpUsage: BumpUsage;
}

/** Open a recorded call in Focus, or open it and send it once (`rerun`). Opening never
 *  sends. The new execution is a new record. */
export async function openHistoryCall(id: string, intent: HistoryIntent, deps: HistoryNavDeps): Promise<void> {
  const isLatest = deps.claim();
  const record = await historyStore.load(id);
  // A newer open wins over a record that loads late. A rerun was asked to send, so it stays.
  if (intent === "open" && !isLatest()) return;
  if (!record) {
    toast.error(messages.history.toast.unavailable);
    return;
  }
  deps.guard(() => {
    const plan = planHistoryOpen(record, deps.tree());
    const origin = plan.kind === "bound" ? plan.origin : null;
    deps.revealFocus();
    workflowStore.setDraft(plan.draft, origin);
    if (origin) void patchUiState({ active_request: { collection_id: origin.collectionId, item_id: origin.requestId } });
    if (plan.kind === "unbound" && plan.originMissing) toast.info(messages.history.notice.originMissing);
    if (intent !== "rerun") return;
    const draft = workflowStore.getState().draft;
    if (!draft) return;
    void recordedDispatch({
      draft,
      envName: workflowStore.activeWorkflow().envName,
      kind: draft.protocol === "grpc" ? recordKind(record) : null,
      recording: { origin, bumpUsage: deps.bumpUsage },
    });
  });
}
