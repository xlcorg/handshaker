import { useSyncExternalStore } from "react";
import type { HttpTemplateIpc } from "@/ipc/bindings";
import type { HttpRun } from "@/features/http/model";
import { newWorkflow, type Draft, type Step, type Workflow } from "./model";
import { addStep, setWorkflowEnv as setWorkflowEnvReducer } from "./reducers";
import { envActiveSet } from "@/ipc/client";

export interface DraftOrigin {
  collectionId: string;
  requestId: string;
  /** Display names for the header breadcrumb; absent for legacy/unknown origins. */
  collectionName?: string;
  requestName?: string;
}

export const CONTENT_KEYS = ["address", "tls", "service", "method", "auth", "requestJson", "metadata"] as const;

/** True when a draft patch changes saved content (so an unbound draft becomes dirty). */
export function isContentPatch(patch: Partial<Step>): boolean {
  return CONTENT_KEYS.some((k) => k in patch);
}

export interface WorkflowState {
  workflows: Workflow[];
  activeWorkflowId: string;
  draft: Draft | null;
  draftOrigin: DraftOrigin | null;
  draftDirty: boolean;
  /** Changes when the open draft's content is replaced, so its editors drop local input. */
  draftSeed: number;
}

function initialState(): WorkflowState {
  const wf = newWorkflow("workflow-1");
  return { workflows: [wf], activeWorkflowId: wf.id, draft: null, draftOrigin: null, draftDirty: false, draftSeed: 0 };
}

let state: WorkflowState = initialState();
const listeners = new Set<() => void>();

function emit() {
  for (const l of listeners) l();
}

export const workflowStore = {
  getState(): WorkflowState {
    return state;
  },
  subscribe(fn: () => void): () => void {
    listeners.add(fn);
    return () => listeners.delete(fn);
  },
  reset() {
    state = initialState();
    emit();
  },
  activeWorkflow(): Workflow {
    return state.workflows.find((w) => w.id === state.activeWorkflowId)!;
  },
  /** Apply a pure transition to the active workflow. */
  update(fn: (wf: Workflow) => Workflow) {
    state = {
      ...state,
      workflows: state.workflows.map((w) =>
        w.id === state.activeWorkflowId ? fn(w) : w,
      ),
    };
    emit();
  },
  setDraft(next: Draft | null, origin: DraftOrigin | null = null) {
    let draft = next;
    if (next) {
      const collectionId = origin?.collectionId ?? next.collectionId ?? null;
      // Preserve object identity when the stamp is a no-op (callers rely on `toBe`).
      draft = next.collectionId === collectionId ? next : { ...next, collectionId };
    }
    state = { ...state, draft, draftOrigin: origin, draftDirty: false };
    emit();
  },
  detachCatalogDraft() {
    if (!state.draftOrigin || !state.draft) return;
    state = { ...state, draft: { ...state.draft, collectionId: null }, draftOrigin: null, draftDirty: true };
    emit();
  },
  /** Show newly saved content in the open draft. Its id and last response stay, so the
   *  editors keep their focus, and the new seed refills their edit buffers. */
  replaceDraftContent(fresh: Draft) {
    const draft = state.draft;
    if (!draft) return;
    let next: Draft = fresh;
    if (draft.protocol === "http" && fresh.protocol === "http") {
      next = { ...draft, template: fresh.template };
    } else if (draft.protocol === "grpc" && fresh.protocol === "grpc") {
      const content = Object.fromEntries(CONTENT_KEYS.map((key) => [key, fresh[key]]));
      next = { ...draft, ...content };
    }
    delete next.literals;
    state = { ...state, draft: next, draftSeed: state.draftSeed + 1 };
    emit();
  },
  setDraftOrigin(origin: DraftOrigin | null) {
    const draft = state.draft
      ? { ...state.draft, collectionId: origin?.collectionId ?? null }
      : null;
    state = { ...state, draft, draftOrigin: origin, draftDirty: false };
    emit();
  },
  updateGrpcDraft(id: string, patch: Partial<Step>) {
    const draft = state.draft;
    if (draft?.id !== id || draft.protocol !== "grpc") return;
    const dirty =
      state.draftDirty || (state.draftOrigin === null && isContentPatch(patch));
    const next = { ...draft, ...patch };
    if (next.requestJson !== draft.requestJson || next.method !== draft.method || next.service !== draft.service) {
      delete next.literals;
    }
    state = { ...state, draft: next, draftDirty: dirty };
    emit();
  },
  /** Every template edit is content, so an unbound draft turns dirty. */
  editHttpTemplate(id: string, patch: Partial<HttpTemplateIpc>) {
    const draft = state.draft;
    if (draft?.id !== id || draft.protocol !== "http") return;
    const dirty = state.draftDirty || state.draftOrigin === null;
    const next = { ...draft, template: { ...draft.template, ...patch } };
    if (draft.literals) {
      const body = draft.literals.body && next.template.body === draft.template.body;
      const query = draft.literals.query && next.template.query === draft.template.query;
      if (body || query) next.literals = { body, query };
      else delete next.literals;
    }
    state = { ...state, draft: next, draftDirty: dirty };
    emit();
  },
  setHttpRun(id: string, run: HttpRun) {
    const draft = state.draft;
    if (draft?.id !== id || draft.protocol !== "http") return;
    state = { ...state, draft: { ...draft, run } };
    emit();
  },
  clearDraft() {
    state = { ...state, draft: null, draftOrigin: null, draftDirty: false };
    emit();
  },
  /** Append a frozen executed snapshot to the active workflow's history. */
  commitExecutedStep(step: Draft) {
    workflowStore.update((w) => addStep(w, step));
  },
  createWorkflow(name: string): Workflow {
    const wf = newWorkflow(name);
    state = { ...state, workflows: [...state.workflows, wf], activeWorkflowId: wf.id };
    emit();
    void envActiveSet(wf.envName);
    return wf;
  },
  setWorkflowEnv(name: string | null) {
    workflowStore.update((w) => setWorkflowEnvReducer(w, name));
    void envActiveSet(name);
  },
  /** Set the active workflow's env from a persisted source WITHOUT echoing back to
   * the backend (used to hydrate on startup from envActiveGet). */
  hydrateEnv(name: string | null) {
    workflowStore.update((w) => setWorkflowEnvReducer(w, name));
  },
  setActiveWorkflow(id: string) {
    const next = state.workflows.find((w) => w.id === id);
    if (!next) return;
    state = { ...state, activeWorkflowId: id };
    emit();
    void envActiveSet(next.envName);
  },
};

export function useWorkflowState(): WorkflowState {
  return useSyncExternalStore(workflowStore.subscribe, workflowStore.getState);
}

export function useActiveWorkflow(): Workflow {
  useWorkflowState(); // subscribe
  return workflowStore.activeWorkflow();
}

export function useDraft(): Draft | null {
  useWorkflowState(); // subscribe
  return workflowStore.getState().draft;
}

export function useDraftOrigin(): DraftOrigin | null {
  useWorkflowState(); // subscribe
  return workflowStore.getState().draftOrigin;
}

export function useDraftDirty(): boolean {
  useWorkflowState(); // subscribe
  return workflowStore.getState().draftDirty;
}
