import { useCallback, useEffect, useRef, useState } from "react";
import { watchCatalog } from "./catalogSync";
import { ipc } from "@/ipc/client";
import type { CollectionIpc, ItemIpc, RequestTemplateIpc } from "@/ipc/bindings";
import { newId } from "@/lib/ids";
import { toast } from "sonner";
import {
  bumpUsageInTree,
  insertItemInTree,
  moveItemAcrossTree,
  moveItemWithinTree,
  removeCollectionFromTree,
  removeItemFromTree,
  renameCollectionInTree,
  renameItemInTree,
  replaceItemInTree,
  setCollectionPinned,
  setNodeExpanded,
} from "./treeEdit";

export interface UseCatalogTree {
  tree: CollectionIpc[];
  /** The tree as of the last applied change, before React re-renders. An action deferred
   *  behind `reload()` reads this, because `tree` in its closure is the stale render. */
  currentTree: () => CollectionIpc[];
  restored: Record<string, number>;
  loading: boolean;
  reload: () => Promise<void>;
  createCollection: (name: string, initial?: { id: string; item: ItemIpc }) => Promise<string>;
  deleteCollection: (collectionId: string) => Promise<void>;
  renameCollection: (collectionId: string, name: string) => Promise<void>;
  setPinned: (collectionId: string, pinned: boolean) => Promise<void>;
  setExpanded: (collectionId: string, itemId: string | null, expanded: boolean) => Promise<void>;
  addItem: (collectionId: string, parentId: string | null, item: ItemIpc) => Promise<void>;
  renameItem: (collectionId: string, itemId: string, name: string) => Promise<void>;
  updateItemContent: (collectionId: string, itemId: string, content: RequestTemplateIpc) => Promise<void>;
  /** Record one execution of a saved request (use_count++ / last_used_at). Best-effort. */
  bumpUsage: (collectionId: string, itemId: string, usedAt: number) => Promise<void>;
  deleteItem: (collectionId: string, itemId: string) => Promise<void>;
  duplicateItem: (collectionId: string, itemId: string) => Promise<ItemIpc | null>;
  moveItem: (collectionId: string, itemId: string, parentId: string | null, position: number) => Promise<void>;
  moveItemAcross: (
    sourceCollectionId: string,
    itemId: string,
    targetCollectionId: string,
    parentId: string | null,
    position: number,
  ) => Promise<void>;
}

function buildCollection(name: string, initial?: { id: string; item: ItemIpc }): CollectionIpc {
  return {
    id: initial?.id ?? newId(),
    name,
    items: initial ? [initial.item] : [],
    variables: {},
    auth: { kind: "none" },
    default_tls: false,
    skip_tls_verify: false,
    pinned: false,
    description: null,
    created_at: Date.now(),
    expanded: false,
  };
}

function errMsg(e: unknown): string {
  const t = e as { message?: string; type?: string };
  return t?.message ?? t?.type ?? "operation failed";
}

/** Depth-first lookup of an item by id within a collection's tree (folders nest). */
function findItemById(items: ItemIpc[], itemId: string): ItemIpc | undefined {
  for (const it of items) {
    if (it.id === itemId) return it;
    if (it.type === "folder") {
      const found = findItemById(it.items, itemId);
      if (found) return found;
    }
  }
  return undefined;
}

/** Display name of an item in a collection, for toast messages (falls back to "item"). */
function itemNameOf(tree: CollectionIpc[], collectionId: string, itemId: string): string {
  const items = tree.find((c) => c.id === collectionId)?.items ?? [];
  return findItemById(items, itemId)?.name ?? "item";
}

/** Display name of a collection, for toast messages (falls back to "collection"). */
function collectionNameOf(tree: CollectionIpc[], collectionId: string): string {
  return tree.find((c) => c.id === collectionId)?.name ?? "collection";
}

export function useCatalogTree(): UseCatalogTree {
  const [tree, setTree] = useState<CollectionIpc[]>([]);
  const [loading, setLoading] = useState(true);
  const treeRef = useRef<CollectionIpc[]>([]);

  const apply = useCallback((t: CollectionIpc[]) => {
    treeRef.current = t;
    setTree(t);
  }, []);

  const currentTree = useCallback(() => treeRef.current, []);

  const load = useCallback(async (initial: boolean) => {
    setLoading(true);
    try {
      const metas = await ipc.collectionList();
      // Only a new profile gets a starter collection. The backend rechecks
      // history and returns any concurrent writes when this is a restart.
      if (initial && metas.length === 0) {
        apply(await ipc.catalogInitialize(buildCollection("My Collection")));
      } else {
        apply(await Promise.all(metas.map((m) => ipc.collectionGet(m.id))));
      }
    } catch (e) {
      toast.error(errMsg(e));
    } finally {
      setLoading(false);
    }
  }, [apply]);

  const reload = useCallback(() => load(false), [load]);
  const [restored, setRestored] = useState<Record<string, number>>({});
  useEffect(() => watchCatalog(currentTree, apply, () => load(true), (ids) => {
    setRestored((old) => {
      const next = { ...old };
      for (const id of ids) next[id] = (old[id] ?? 0) + 1;
      return next;
    });
  }), [currentTree, apply, load]);

  /** Apply a local transform, run the IPC call, toast the result, roll back on rejection. */
  const optimistic = useCallback(
    async (
      next: (prev: CollectionIpc[]) => CollectionIpc[],
      call: (before: CollectionIpc[]) => Promise<unknown>,
      labels: { ok?: string; err?: string },
    ) => {
      const snapshot = treeRef.current;
      const proposed = next(snapshot);
      apply(proposed);
      try {
        await call(snapshot);
        if (labels.ok) toast.success(labels.ok);
      } catch (e) {
        // Only undo roots that still point at this optimistic edit.
        const current = treeRef.current;
        const rolled = current.flatMap(root => {
          if (!proposed.includes(root)) return [root];
          const prior = snapshot.find(c => c.id === root.id);
          return prior ? [prior] : [];
        });
        for (const [index, root] of snapshot.entries()) {
          if (!proposed.some(c => c.id === root.id) && !current.some(c => c.id === root.id)) rolled.splice(index, 0, root);
        }
        apply(rolled);
        if (labels.err) toast.error(labels.err);
        throw e;
      }
    },
    [apply],
  );

  const createCollection = useCallback(
    async (name: string, initial?: { id: string; item: ItemIpc }) => {
      const c = buildCollection(name, initial);
      await optimistic((prev) => [...prev, c], () => ipc.collectionUpsert(c), {
        err: `Couldn't create "${name}"`,
      });
      return c.id;
    },
    [optimistic],
  );

  const deleteCollection = useCallback(
    (collectionId: string) => {
      const name = collectionNameOf(treeRef.current, collectionId);
      return optimistic(
        (prev) => removeCollectionFromTree(prev, collectionId),
        () => ipc.collectionDelete(collectionId),
        { ok: `Deleted "${name}"`, err: `Couldn't delete "${name}"` },
      );
    },
    [optimistic],
  );

  const renameCollection = useCallback(
    (collectionId: string, name: string) => {
      const prevName = collectionNameOf(treeRef.current, collectionId);
      return optimistic(
        (prev) => renameCollectionInTree(prev, collectionId, name),
        (before) => ipc.collectionUpsert(treeRef.current.find((c) => c.id === collectionId)!, before.find(c => c.id === collectionId)!),
        { ok: `Renamed to "${name}"`, err: `Couldn't rename "${prevName}"` },
      );
    },
    [optimistic],
  );

  const setPinned = useCallback(
    (collectionId: string, pinned: boolean) => {
      const name = collectionNameOf(treeRef.current, collectionId);
      return optimistic(
        (prev) => setCollectionPinned(prev, collectionId, pinned),
        (before) => ipc.collectionUpsert(treeRef.current.find((c) => c.id === collectionId)!, before.find(c => c.id === collectionId)!),
        { ok: pinned ? `Pinned "${name}"` : `Unpinned "${name}"`, err: `Couldn't update pin for "${name}"` },
      );
    },
    [optimistic],
  );

  const setExpanded = useCallback(
    (collectionId: string, itemId: string | null, expanded: boolean) =>
      optimistic(
        (prev) => setNodeExpanded(prev, collectionId, itemId, expanded),
        () => ipc.collectionSetExpanded(collectionId, itemId, expanded),
        // Expansion is silent on success; only surface a failure.
        { err: "Couldn't save expansion" },
      ),
    [optimistic],
  );

  const addItem = useCallback(
    (collectionId: string, parentId: string | null, item: ItemIpc) =>
      optimistic(
        (prev) => insertItemInTree(prev, collectionId, parentId, item),
        () => ipc.collectionAddItem(collectionId, parentId, item),
        // Adds are silent on success; only report failure.
        { err: `Couldn't add ${item.type}` },
      ),
    [optimistic],
  );

  const renameItem = useCallback(
    (collectionId: string, itemId: string, name: string) => {
      const prevName = itemNameOf(treeRef.current, collectionId, itemId);
      return optimistic(
        (prev) => renameItemInTree(prev, collectionId, itemId, name),
        () => ipc.collectionRenameItem(collectionId, itemId, name),
        { ok: `Renamed to "${name}"`, err: `Couldn't rename "${prevName}"` },
      );
    },
    [optimistic],
  );

  const updateItemContent = useCallback(
    (collectionId: string, itemId: string, content: RequestTemplateIpc) =>
      optimistic(
        (prev) => replaceItemInTree(prev, collectionId, itemId, content),
        (before) => ipc.collectionUpsert(treeRef.current.find((c) => c.id === collectionId)!, before.find(c => c.id === collectionId)!),
        // Saves are silent on success; only report failure.
        { err: "Couldn't save request" },
      ),
    [optimistic],
  );

  const bumpUsage = useCallback(
    (collectionId: string, itemId: string, usedAt: number) =>
      optimistic(
        (prev) => bumpUsageInTree(prev, collectionId, itemId, usedAt),
        () => ipc.collectionBumpUsage(collectionId, itemId, usedAt),
        // Best-effort usage tracking: silent on both success AND failure (no toast) —
        // a flaky bump must never nag. The optimistic helper still rolls the in-memory
        // increment back if the backend call rejects, keeping the tree consistent.
        {},
      ),
    [optimistic],
  );

  const deleteItem = useCallback(
    (collectionId: string, itemId: string) => {
      const name = itemNameOf(treeRef.current, collectionId, itemId);
      return optimistic(
        (prev) => removeItemFromTree(prev, collectionId, itemId),
        () => ipc.collectionDeleteItem(collectionId, itemId),
        { ok: `Deleted "${name}"`, err: `Couldn't delete "${name}"` },
      );
    },
    [optimistic],
  );

  // Backend assigns the new id and deep-copies; reload the affected collection
  // and hand the caller the duplicated item (null if not found — race, or a folder
  // the caller doesn't care about).
  const duplicateItem = useCallback(
    async (collectionId: string, itemId: string): Promise<ItemIpc | null> => {
      const name = itemNameOf(treeRef.current, collectionId, itemId);
      try {
        const newItemId = await ipc.collectionDuplicateItem(collectionId, itemId);
        const fresh = await ipc.collectionGet(collectionId);
        apply(treeRef.current.map((c) => (c.id === collectionId ? fresh : c)));
        // Duplicates are silent on success; only report failure.
        return findItemById(fresh.items, newItemId) ?? null;
      } catch (e) {
        toast.error(`Couldn't duplicate "${name}"`);
        throw e;
      }
    },
    [apply],
  );

  const moveItem = useCallback(
    (collectionId: string, itemId: string, parentId: string | null, position: number) => {
      const name = itemNameOf(treeRef.current, collectionId, itemId);
      return optimistic(
        (prev) => moveItemWithinTree(prev, collectionId, itemId, parentId, position),
        () => ipc.collectionMoveItem(collectionId, itemId, parentId, position),
        { ok: `Moved "${name}"`, err: `Couldn't move "${name}"` },
      );
    },
    [optimistic],
  );

  const moveItemAcross = useCallback(
    (
      sourceCollectionId: string,
      itemId: string,
      targetCollectionId: string,
      parentId: string | null,
      position: number,
    ) => {
      const name = itemNameOf(treeRef.current, sourceCollectionId, itemId);
      return optimistic(
        (prev) => moveItemAcrossTree(prev, sourceCollectionId, itemId, targetCollectionId, parentId, position),
        () => ipc.collectionMoveItemAcross(sourceCollectionId, itemId, targetCollectionId, parentId, position),
        { ok: `Moved "${name}"`, err: `Couldn't move "${name}"` },
      );
    },
    [optimistic],
  );

  return {
    tree,
    currentTree,
    restored,
    loading,
    reload,
    createCollection,
    deleteCollection,
    renameCollection,
    setPinned,
    setExpanded,
    addItem,
    renameItem,
    updateItemContent,
    bumpUsage,
    deleteItem,
    duplicateItem,
    moveItem,
    moveItemAcross,
  };
}
