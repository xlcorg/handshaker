import type { DraftOrigin } from "@/features/workflow/store";

/** Whether opening another request should prompt before replacing the current draft.
 *  A bound draft needs it only when `unsaved`: its autosave is off or has stopped. */
export function needsDiscardConfirm(origin: DraftOrigin | null, dirty: boolean, unsaved = false): boolean {
  return unsaved || (origin === null && dirty);
}
