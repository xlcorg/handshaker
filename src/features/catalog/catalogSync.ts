import type { CatalogChanged, CollectionIpc } from "@/ipc/bindings";
import { agentPresenceGet, ipc } from "@/ipc/client";
import { onAgentPresenceChanged, onCatalogChanged } from "@/ipc/events";
import { catalogEdits, withReply } from "./catalogEdits";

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

/** The one refresh path. The subscription precedes the first snapshot, and every read
 * takes its turn in the save queue, so an older snapshot cannot replace a newer save. */
export function watchCatalog(
  current: () => CollectionIpc[],
  starter: () => CollectionIpc,
) {
  let stopped = false;
  let revision = -1;
  let dirty = true;
  let seeded = false;
  let failing = false;
  // At most one full read and one revision check wait for their turn. Saves would
  // otherwise queue behind a growing backlog while the backend does not answer.
  let waiting: Promise<boolean> | null = null;
  let checking = false;
  const unlisten: Array<() => void> = [];
  function enqueue(work: () => Promise<void>): Promise<boolean> {
    return catalogEdits.exclusive(async () => {
      if (stopped) return false;
      try {
        await work();
        return true;
      } catch {
        // Background retries report a lasting failure once.
        if (!failing && !stopped) catalogEdits.refreshFailed();
        failing = dirty = true;
        return false;
      }
    });
  }
  function refresh(): Promise<boolean> {
    waiting ??= enqueue(async () => {
      waiting = null;
      await reconcile();
    });
    return waiting;
  }
  async function reconcile(event?: CatalogChanged) {
    if (event && !dirty && revision >= event.revision) return;
    const ids =
      event && !dirty && revision + 1 === event.revision
        ? [...event.changed_ids, ...event.removed_ids]
        : null;
    let snapshot = await withReply(ipc.catalogSnapshot(ids));
    if (ids && snapshot.revision !== event?.revision) {
      snapshot = await withReply(ipc.catalogSnapshot(null));
    }
    if (stopped || snapshot.revision < revision) return;
    // Only a new profile gets a starter collection. The backend rechecks history
    // and returns any concurrent writes when this is a restart.
    if (!seeded && snapshot.collections.length === 0) {
      snapshot.collections = await withReply(ipc.catalogInitialize(starter()));
      if (stopped) return;
    }
    seeded = true;
    catalogEdits.replaceTree(
      ids && event?.revision === snapshot.revision
        ? mergeRoots(current(), ids, snapshot.collections)
        : snapshot.collections,
    );
    revision = snapshot.revision;
    dirty = failing = false;
  }
  function check(remote: number) {
    if (checking || (remote <= revision && !dirty)) return;
    checking = true;
    void enqueue(async () => {
      checking = false;
      if (remote > revision || dirty) await reconcile();
    });
  }
  async function subscribe() {
    const stop = await onCatalogChanged((e) =>
      void enqueue(async () => {
        if (dirty) void refresh();
        else await reconcile(e);
      }),
    );
    if (stopped) stop();
    else unlisten.push(stop);
    const presence = await onAgentPresenceChanged((e) =>
      check(e.snapshot.catalog_revision),
    );
    if (stopped) presence();
    else unlisten.push(presence);
  }
  // Without events the revision check below still finds every change.
  const ready = subscribe()
    .catch(() => {})
    .then(refresh);
  window.addEventListener("focus", refresh);
  // A dropped final event is invisible until the next activity. Compare only
  // the independent revision here, without reloading the catalog on every tick.
  const timer = window.setInterval(() => {
    void agentPresenceGet()
      .then((s) => check(s.catalog_revision))
      .catch(() => {
        dirty = true;
      });
  }, 5000);
  return {
    ready,
    /** False when the saved values could not be read. */
    async refresh() {
      const ok = await refresh();
      if (!ok && !stopped) catalogEdits.refreshFailed();
      return ok;
    },
    stop() {
      stopped = true;
      window.clearInterval(timer);
      window.removeEventListener("focus", refresh);
      unlisten.forEach((fn) => fn());
    },
  };
}
