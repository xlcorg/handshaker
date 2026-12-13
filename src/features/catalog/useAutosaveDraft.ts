import { useEffect, useRef } from "react";
import type { RequestTemplateIpc } from "@/ipc/bindings";
import { useDraft, useDraftOrigin, workflowStore } from "@/features/workflow/store";
import { autosaveDraft } from "./save";

const AUTOSAVE_DELAY_MS = 500;

/**
 * Debounced autosave of an **origin-bound** draft: every content edit rebuilds the owning
 * request's template and persists it via `updateItemContent`. Unbound drafts (and the bind
 * moment itself, which carries no edit yet) never autosave.
 */
export function useAutosaveDraft(
  updateItemContent: (collectionId: string, itemId: string, content: RequestTemplateIpc) => Promise<void>,
  delayMs: number = AUTOSAVE_DELAY_MS,
): void {
  const draft = useDraft();
  const origin = useDraftOrigin();
  // History can open a fresh draft for the same saved request with different
  // body/query values. Treat that as a bind, even when the origin is unchanged.
  const boundKey = origin && draft ? `${origin.collectionId}/${origin.requestId}/${draft.id}` : null;
  const http = draft?.protocol === "http" ? draft.template : null;
  const grpc = draft?.protocol === "grpc" ? draft : null;
  const draftRef = useRef(draft);
  draftRef.current = draft;
  const skipRef = useRef<string | null>(null);

  useEffect(() => {
    skipRef.current = boundKey;
  }, [boundKey]);

  useEffect(() => {
    if (!origin || !draftRef.current) return;
    if (skipRef.current === boundKey) {
      skipRef.current = null;
      return;
    }
    const t = setTimeout(() => {
      const current = draftRef.current;
      if (!current || workflowStore.getState().draftOrigin !== origin) return;
      void autosaveDraft(updateItemContent, origin, current);
    }, delayMs);
    return () => clearTimeout(t);
  }, [
    boundKey, origin, delayMs, updateItemContent, http,
    grpc?.address, grpc?.tls, grpc?.service, grpc?.method, grpc?.auth, grpc?.requestJson, grpc?.metadata,
  ]);
}
