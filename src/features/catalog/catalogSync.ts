import type { CatalogChanged, CollectionIpc } from "@/ipc/bindings";
import { agentPresenceGet, ipc } from "@/ipc/client";
import { onAgentPresenceChanged, onCatalogChanged } from "@/ipc/events";
import { workflowStore } from "@/features/workflow/store";
import { findSavedRequest } from "./treeNav";

/** Keep an open editor's text even if its item is removed, moved or replaced. */
export function reconcileDraft(
  before: CollectionIpc[],
  after: CollectionIpc[],
) {
  const { draftOrigin: origin } = workflowStore.getState();
  if (!origin) return;
  const previous = findSavedRequest(
    before,
    origin.collectionId,
    origin.requestId,
  );
  const current = findSavedRequest(
    after,
    origin.collectionId,
    origin.requestId,
  );
  if (
    !current ||
    (previous &&
      JSON.stringify(previous.template) !== JSON.stringify(current.template))
  ) {
    workflowStore.detachCatalogDraft();
  }
}

export function mergeRoots(
  tree: CollectionIpc[],
  affected: string[],
  fresh: CollectionIpc[],
) {
  const roots = new Map(fresh.map((c) => [c.id, c]));
  const ids = new Set(affected);
  const result = tree.flatMap((c) => {
    if (!ids.has(c.id)) return [c];
    const replacement = roots.get(c.id);
    roots.delete(c.id);
    return replacement ? [replacement] : [];
  });
  return result.concat(Array.from(roots.values()));
}

const restoreListeners = new Set<(ids: string[]) => Promise<void>>();

/** Called only after the user confirms a full replacement. The IPC result
 * can arrive on either side of CatalogChanged, so refresh on the same queue. */
export async function notifyCollectionRestore(ids: string[]) {
  await Promise.all(Array.from(restoreListeners, (listener) => listener(ids)));
}

/** The subscription precedes the snapshot. One reader serializes application
 * of roots, even if a notification arrives while the previous fetch is pending. */
export function watchCatalog(
  current: () => CollectionIpc[],
  apply: (roots: CollectionIpc[]) => void,
  initial: () => Promise<void>,
  onRestored?: (ids: string[]) => void,
) {
  let stopped = false;
  let revision = -1;
  let dirty = false;
  const pendingRestores = new Set<string>();
  const unlisten: Array<() => void> = [];
  let queue = Promise.resolve();
  function enqueue(work: () => Promise<void>) {
    queue = queue
      .then(async () => {
        if (!stopped) await work();
      })
      .catch(() => {
        dirty = true;
      });
    return queue;
  }
  async function reconcile(event?: CatalogChanged) {
    if (event && !dirty && revision >= event.revision) return;
    const ids =
      event && !dirty && revision + 1 === event.revision
        ? [...event.changed_ids, ...event.removed_ids]
        : null;
    let snapshot = await ipc.catalogSnapshot(ids);
    if (ids && snapshot.revision !== event?.revision) {
      snapshot = await ipc.catalogSnapshot(null);
    }
    if (stopped || snapshot.revision < revision) return;
    const before = current();
    const next =
      ids && event?.revision === snapshot.revision
        ? mergeRoots(before, ids, snapshot.collections)
        : snapshot.collections;
    reconcileDraft(before, next);
    apply(next);
    if (pendingRestores.size) {
      onRestored?.([...pendingRestores]);
      pendingRestores.clear();
    }
    revision = snapshot.revision;
    dirty = false;
  }
  function check(remote: number) {
    if (remote > revision || dirty)
      enqueue(async () => {
        if (remote > revision || dirty) await reconcile();
      });
  }
  async function subscribe() {
    const stop = await onCatalogChanged((e) => enqueue(() => reconcile(e)));
    if (stopped) stop();
    else unlisten.push(stop);
    const presence = await onAgentPresenceChanged((e) =>
      check(e.snapshot.catalog_revision),
    );
    if (stopped) presence();
    else unlisten.push(presence);
  }
  enqueue(async () => {
    try {
      await subscribe();
    } catch {
      if (!stopped) await initial();
      dirty = true;
      return;
    }
    if (!stopped) await initial();
    if (!stopped) await reconcile();
  });
  const refreshAfterRestore = (ids: string[]) => enqueue(async () => {
    // Mark these only once older reads finish. A failed read is retried
    // through the normal gap reconciliation path.
    for (const id of ids) pendingRestores.add(id);
    await reconcile();
  });
  restoreListeners.add(refreshAfterRestore);
  const wake = () => enqueue(() => reconcile());
  window.addEventListener("focus", wake);
  // A dropped final event is invisible until the next activity. Compare only
  // the independent revision here, without reloading the catalog on every tick.
  const timer = window.setInterval(() => {
    void agentPresenceGet()
      .then((s) => check(s.catalog_revision))
      .catch(() => {
        dirty = true;
      });
  }, 5000);
  return () => {
    stopped = true;
    restoreListeners.delete(refreshAfterRestore);
    window.clearInterval(timer);
    window.removeEventListener("focus", wake);
    unlisten.forEach((fn) => fn());
  };
}
