import { useSyncExternalStore } from "react";
import type { RequestTemplateIpc } from "@/ipc/bindings";
import {
  CONTENT_KEYS,
  useDraftOrigin,
  workflowStore,
  type DraftOrigin,
} from "@/features/workflow/store";
import type { Draft } from "@/features/workflow/model";
import { openSavedRequest } from "./actions";
import {
  catalogEdits,
  deepEqual,
  editKey,
  readTarget,
  type EditTarget,
  type SaveStatus,
} from "./catalogEdits";
import { draftFromTemplate, templateOf } from "./mapping";
import { findSavedRequest } from "./treeNav";

/** `detached` is a bound draft that may differ from its saved request, as a History call
 *  can. Nothing is saved over the original. */
export type DraftSaveStatus = SaveStatus | "detached";

interface Link {
  target: EditTarget;
  key: string;
  attached: boolean;
  /** Input typed while detached. */
  edited: boolean;
  seed: number;
  /** The saved request was seen in the tree. */
  found: boolean;
}

let link: Link | null = null;

function contentChanged(a: Draft, b: Draft): boolean {
  if (a.protocol === "http" || b.protocol === "http") {
    return (
      a.protocol !== "http" ||
      b.protocol !== "http" ||
      a.template !== b.template
    );
  }
  return CONTENT_KEYS.some((key) => a[key] !== b[key]);
}

function bind(draft: Draft, origin: DraftOrigin): Link {
  const target: EditTarget = {
    collectionId: origin.collectionId,
    field: "request",
    requestId: origin.requestId,
  };
  const key = editKey(target);
  const saved = catalogEdits.current(target);
  // A literal History body can equal the saved text and still send something else.
  const attached =
    saved !== undefined &&
    !draft.literals &&
    deepEqual(templateOf(draft), saved);
  if (attached) catalogEdits.open(target, saved);
  return {
    target,
    key,
    attached,
    edited: false,
    seed: catalogEdits.session(key)?.seed ?? 0,
    found: saved !== undefined,
  };
}

/** Bind the open draft to the request just created from `created`. That content is the
 *  original of every later edit, even when another writer has changed the request since.
 *  The caller refreshes next, which shows or reports such a change. */
export function bindCreatedDraft(
  origin: DraftOrigin,
  created: RequestTemplateIpc,
): void {
  workflowStore.setDraftOrigin(origin);
  const { draft } = workflowStore.getState();
  if (!link || !draft) return;
  link.attached = link.found = true;
  catalogEdits.open(link.target, created);
  catalogEdits.edit(link.key, templateOf(draft));
}

/** Connect the Focus draft to the edit queue. Store listeners run inside the store call,
 *  so a request switch hands off the old draft before React unmounts its editor. */
export function installDraftAutosave(): () => void {
  let draft: Draft | null = null;
  let origin: DraftOrigin | null = null;

  const onDraft = () => {
    const before = { draft, origin };
    const state = workflowStore.getState();
    draft = state.draft;
    origin = state.draftOrigin;
    const sameDraft = draft?.id === before.draft?.id;
    if (
      !sameDraft ||
      origin?.collectionId !== before.origin?.collectionId ||
      origin?.requestId !== before.origin?.requestId
    ) {
      if (link?.attached) catalogEdits.close(link.key);
      link = draft && origin ? bind(draft, origin) : null;
      return;
    }
    if (
      !link ||
      !draft ||
      !before.draft ||
      !contentChanged(before.draft, draft)
    )
      return;
    if (link.attached) catalogEdits.edit(link.key, templateOf(draft));
    else link.edited = true;
  };

  let snapshots = catalogEdits.snapshots();
  const onEdits = () => {
    const refreshed = snapshots !== catalogEdits.snapshots();
    snapshots = catalogEdits.snapshots();
    if (!link || !draft || !origin) return;
    const session = link.attached ? catalogEdits.session(link.key) : undefined;
    if (session && session.seed !== link.seed) {
      link.seed = session.seed;
      workflowStore.replaceDraftContent(
        draftFromTemplate(
          session.latest as RequestTemplateIpc,
          origin.collectionId,
        ),
      );
    }
    if (!refreshed) return;
    const found = readTarget(catalogEdits.tree(), link.target) !== undefined;
    if (link.found && !found) workflowStore.detachCatalogDraft();
    else if (!link.attached && !link.edited && found)
      link = bind(draft, origin);
  };

  link = null;
  onDraft();
  const offDraft = workflowStore.subscribe(onDraft);
  const offEdits = catalogEdits.subscribe(onEdits);
  return () => {
    offDraft();
    offEdits();
  };
}

/** Hand off the draft's latest edit when the user leaves one of its tabs. */
export function flushDraft(): void {
  if (link?.attached) void catalogEdits.flush(link.key);
}

/** True when leaving the bound draft would lose input that cannot be saved. */
export function draftNeedsSave(): boolean {
  if (!link) return false;
  return link.attached
    ? !!catalogEdits.session(link.key)?.stopped
    : link.edited;
}

/** Replace the draft with its saved request. */
export async function reloadDraft(): Promise<void> {
  const current = link;
  if (!current || !(await catalogEdits.reload([current.key]))) return;
  if (link !== current || current.attached) return;
  const { collectionId, requestId = "" } = current.target;
  const saved = findSavedRequest(catalogEdits.tree(), collectionId, requestId);
  if (saved) openSavedRequest(collectionId, saved);
}

export function useDraftSaveStatus(): DraftSaveStatus {
  useDraftOrigin();
  return useSyncExternalStore(catalogEdits.subscribe, () => {
    if (!link) return "saved";
    return link.attached ? catalogEdits.status(link.key) : "detached";
  });
}
