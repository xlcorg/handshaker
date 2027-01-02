import type { RequestTemplateIpc, SavedRequestIpc } from "@/ipc/bindings";
import { workflowStore } from "@/features/workflow/store";
import { newStep } from "@/features/workflow/model";
import { newHttpStep } from "@/features/http/model";
import { callKeyOf, lastExecutedFor, seedFrom } from "@/features/workflow/lastExecuted";
import { catalogEdits } from "./catalogEdits";
import { draftFromTemplate } from "./mapping";

/** Open a saved request in Focus as the global pending-draft, bound to its origin.
 *  The Response panel is seeded with THIS session's last executed call of the same
 *  call key (from the workflow history). */
export function openSavedRequest(collectionId: string, saved: SavedRequestIpc): void {
  // The caller's copy can be older than the tree or a save that is still running.
  const template = catalogEdits.current({ collectionId, field: "request", requestId: saved.id });
  const draft = draftFromTemplate((template as RequestTemplateIpc | undefined) ?? saved.template, collectionId);
  const last = lastExecutedFor(workflowStore.activeWorkflow().steps, callKeyOf(draft));
  workflowStore.setDraft(seedFrom(draft, last), {
    collectionId,
    requestId: saved.id,
    requestName: saved.name,
  });
}

/** Start a fresh, empty pending-draft in Focus (header `+` / menu "Add request").
 *  TLS is left inherit (null) so saving into a TLS collection picks up its default_tls
 *  instead of freezing plaintext — the frozen-TLS bug. */
export function newRequestDraft(): void {
  workflowStore.setDraft(newStep({ address: "", service: "", method: "" }));
}

/** Start a fresh HTTP draft in Focus: `GET` and an empty URL. */
export function newHttpRequestDraft(): void {
  workflowStore.setDraft(newHttpStep());
}
