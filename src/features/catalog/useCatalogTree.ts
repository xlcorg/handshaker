import { useCallback, useEffect, useRef, useState } from "react";
import { catalogEdits } from "./catalogEdits";
import { watchCatalog } from "./catalogSync";
import { ipc } from "@/ipc/client";
import type { CollectionIpc, ItemIpc } from "@/ipc/bindings";
import { newId } from "@/lib/ids";
import { messages } from "@/lib/messages";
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
  setCollectionPinned,
  setNodeExpanded,
} from "./treeEdit";

const m = messages.catalog.treeActions;

export interface UseCatalogTree {
  tree: CollectionIpc[];
  /** The tree as of the last applied change, before React re-renders. An action deferred
   *  behind `reload()` reads this, because `tree` in its closure is the stale render. */
  currentTree: () => CollectionIpc[];
  loading: boolean;
  reload: () => Promise<void>;
  createCollection: (name: string, initial?: { id: string; item: ItemIpc }) => Promise<string>;
  deleteCollection: (collectionId: string) => Promise<void>;
  renameCollection: (collectionId: string, name: string) => Promise<void>;
  setPinned: (collectionId: string, pinned: boolean) => Promise<void>;
  setExpanded: (collectionId: string, itemId: string | null, expanded: boolean) => Promise<void>;
  addItem: (collectionId: string, parentId: string | null, item: ItemIpc) => Promise<void>;
  renameItem: (collectionId: string, itemId: string, name: string) => Promise<void>;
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
    variables: [],
    auth: { kind: "none" },
    default_tls: false,
    skip_tls_verify: false,
    pinned: false,
    description: null,
    created_at: Date.now(),
    expanded: false,
  };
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

/** Display name of an item in a collection, for toast messages (falls back to a generic word). */
function itemNameOf(tree: CollectionIpc[], collectionId: string, itemId: string): string {
  const items = tree.find((c) => c.id === collectionId)?.items ?? [];
  return findItemById(items, itemId)?.name ?? m.unknownItem;
}

/** Display name of a collection, for toast messages (falls back to a generic word). */
function collectionNameOf(tree: CollectionIpc[], collectionId: string): string {
  return tree.find((c) => c.id === collectionId)?.name ?? m.unknownCollection;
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

  const watch = useRef<ReturnType<typeof watchCatalog> | null>(null);
  const reload = useCallback(async () => {
    setLoading(true);
    await watch.current?.refresh();
    setLoading(false);
  }, []);

  useEffect(() => {
    const active = watchCatalog(currentTree, () => buildCollection(m.starterName));
    watch.current = active;
    catalogEdits.connect({ tree: currentTree, apply, refresh: active.refresh });
    void active.ready.then(() => setLoading(false));
    return active.stop;
  }, [currentTree, apply]);

  /** Apply a local transform, run the IPC call, toast the result, roll back on rejection. */
  const optimistic = useCallback(
    async (
      next: (prev: CollectionIpc[]) => CollectionIpc[],
      call: () => Promise<unknown>,
      labels: { ok?: string; err?: string },
    ) => {
      const snapshot = treeRef.current;
      const proposed = next(snapshot);
      apply(proposed);
      try {
        await call();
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
        if (!catalogEdits.handleRecovery(e) && labels.err) toast.error(labels.err);
        // A save can land on top of this edit and keep it from rolling back.
        void watch.current?.refresh();
        throw e;
      }
    },
    [apply],
  );

  const createCollection = useCallback(
    async (name: string, initial?: { id: string; item: ItemIpc }) => {
      const c = buildCollection(name, initial);
      await optimistic((prev) => [...prev, c], () => ipc.collectionCreate(c), {
        err: m.createFailed(name),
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
        { ok: m.deleted(name), err: m.deleteFailed(name) },
      );
    },
    [optimistic],
  );

  const renameCollection = useCallback(
    (collectionId: string, name: string) => {
      const prevName = collectionNameOf(treeRef.current, collectionId);
      return optimistic(
        (prev) => renameCollectionInTree(prev, collectionId, name),
        // Only the value being replaced has to match, not the whole collection.
        () => ipc.collectionEdit(collectionId, { field: "name", base: prevName, next: name }),
        { ok: m.renamed(name), err: m.renameFailed(prevName) },
      );
    },
    [optimistic],
  );

  const setPinned = useCallback(
    (collectionId: string, pinned: boolean) => {
      const name = collectionNameOf(treeRef.current, collectionId);
      const base = !!treeRef.current.find((c) => c.id === collectionId)?.pinned;
      return optimistic(
        (prev) => setCollectionPinned(prev, collectionId, pinned),
        () => ipc.collectionEdit(collectionId, { field: "pinned", base, next: pinned }),
        { ok: pinned ? m.pinned(name) : m.unpinned(name), err: m.pinFailed(name) },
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
        { err: m.expandFailed },
      ),
    [optimistic],
  );

  const addItem = useCallback(
    (collectionId: string, parentId: string | null, item: ItemIpc) =>
      optimistic(
        (prev) => insertItemInTree(prev, collectionId, parentId, item),
        () => ipc.collectionAddItem(collectionId, parentId, item),
        // Adds are silent on success; only report failure.
        { err: m.addFailed(item.type) },
      ),
    [optimistic],
  );

  const renameItem = useCallback(
    (collectionId: string, itemId: string, name: string) => {
      const prevName = itemNameOf(treeRef.current, collectionId, itemId);
      return optimistic(
        (prev) => renameItemInTree(prev, collectionId, itemId, name),
        () => ipc.collectionRenameItem(collectionId, itemId, name),
        { ok: m.renamed(name), err: m.renameFailed(prevName) },
      );
    },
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
        { ok: m.deleted(name), err: m.deleteFailed(name) },
      );
    },
    [optimistic],
  );

  // Backend assigns the new id and deep-copies; refresh the tree
  // and hand the caller the duplicated item (null if not found — race, or a folder
  // the caller doesn't care about).
  const duplicateItem = useCallback(
    async (collectionId: string, itemId: string): Promise<ItemIpc | null> => {
      const name = itemNameOf(treeRef.current, collectionId, itemId);
      try {
        const newItemId = await ipc.collectionDuplicateItem(collectionId, itemId);
        // Duplicates are silent on success; only report failure.
        await watch.current?.refresh();
        const items = treeRef.current.find((c) => c.id === collectionId)?.items ?? [];
        return findItemById(items, newItemId) ?? null;
      } catch (e) {
        if (!catalogEdits.handleRecovery(e)) toast.error(m.duplicateFailed(name));
        throw e;
      }
    },
    [],
  );

  const moveItem = useCallback(
    (collectionId: string, itemId: string, parentId: string | null, position: number) => {
      const name = itemNameOf(treeRef.current, collectionId, itemId);
      return optimistic(
        (prev) => moveItemWithinTree(prev, collectionId, itemId, parentId, position),
        () => ipc.collectionMoveItem(collectionId, itemId, parentId, position),
        { ok: m.moved(name), err: m.moveFailed(name) },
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
        { ok: m.moved(name), err: m.moveFailed(name) },
      );
    },
    [optimistic],
  );

  return {
    tree,
    currentTree,
    loading,
    reload,
    createCollection,
    deleteCollection,
    renameCollection,
    setPinned,
    setExpanded,
    addItem,
    renameItem,
    bumpUsage,
    deleteItem,
    duplicateItem,
    moveItem,
    moveItemAcross,
  };
}
