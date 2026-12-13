import { forwardRef, useEffect, useImperativeHandle, useMemo, useRef, useState, type KeyboardEvent } from "react";
import type { CollectionIpc, SavedRequestIpc } from "@/ipc/bindings";
import { CollectionNode } from "./CollectionNode";
import { messages } from "@/lib/messages";
import { ConfirmDeleteDialog } from "./ConfirmDeleteDialog";
import { allContainerIds, expandedIds, flattenVisible, pathToItem } from "./treeNav";
import { planDrop, type DragData, type DropTarget, type DropZone } from "./dnd";
import type { TreeCallbacks } from "./treeTypes";
import { SidebarMenu } from "@/components/ui/sidebar";
import { ScrollArea } from "@/components/ui/scroll-area";

export interface CollectionTreeHandle {
  /** Expand every top-level collection (nested folders keep their own state). */
  expandAll(): void;
  /** Collapse every top-level collection. */
  collapseAll(): void;
}

export interface CollectionTreeProps {
  collections: CollectionIpc[]; // already sorted + filtered by SidebarShell
  filterActive: boolean;
  activeItemId: string | null;
  /** Collection whose overview is the active main panel ("in focus"), or null. */
  activeCollectionId: string | null;
  editingId: string | null;
  onEditingChange: (id: string | null) => void;
  onOpenRequest: (collectionId: string, req: SavedRequestIpc) => void;
  onOpenCollection: (collectionId: string) => void;
  onRenameItem: (collectionId: string, itemId: string, name: string) => void;
  onRenameCollection: (collectionId: string, name: string) => void;
  onDuplicateItem: (collectionId: string, itemId: string) => void;
  onDeleteItem: (collectionId: string, itemId: string) => void;
  onDeleteCollection: (collectionId: string) => void;
  onExportCollection: (collectionId: string) => void;
  onVersionHistory: (collectionId: string) => void;
  onAddRequest: (collectionId: string, parentId: string | null) => void;
  onAddHttpRequest: (collectionId: string, parentId: string | null) => void;
  onAddFolder: (collectionId: string, parentId: string | null) => void;
  onSetPinned: (collectionId: string, pinned: boolean) => void;
  onMoveItem: (collectionId: string, itemId: string, parentId: string | null, position: number) => void;
  onMoveItemAcross: (
    sourceCollectionId: string,
    itemId: string,
    targetCollectionId: string,
    parentId: string | null,
    position: number,
  ) => void;
  onSetExpanded: (collectionId: string, itemId: string | null, expanded: boolean) => void;
}

const AUTO_EXPAND_MS = 700;

function firstOpenedChild(el: HTMLElement): HTMLElement | null {
  const item = el.closest("li");
  if (!item) return null;
  for (const node of item.children) {
    if (node.tagName === "UL" && node.firstElementChild instanceof HTMLElement) {
      return node.firstElementChild;
    }
  }
  return null;
}

type DeleteTarget =
  | { kind: "item"; collectionId: string; itemId: string }
  | { kind: "collection"; collectionId: string };

export const CollectionTree = forwardRef<CollectionTreeHandle, CollectionTreeProps>(
  function CollectionTree(props, ref) {
  const { collections, filterActive, editingId } = props;
  const revealId = props.activeCollectionId ?? props.activeItemId;
  const [open, setOpen] = useState<Set<string>>(new Set());
  const [focusedId, setFocusedId] = useState<string | null>(null);
  const [delTarget, setDelTarget] = useState<DeleteTarget | null>(null);
  const [drag, setDrag] = useState<DragData | null>(null);
  const [dropHint, setDropHint] = useState<{ id: string; zone: DropZone } | null>(null);
  const seededRef = useRef(false);
  const revealedRef = useRef<string | null>(null);
  const scrolledRef = useRef<string | null>(null);
  const treeRef = useRef<HTMLDivElement>(null);
  const autoExpandRef = useRef<{ id: string | null; timer: ReturnType<typeof setTimeout> | null }>({
    id: null,
    timer: null,
  });

  // Seed open-state once from persisted expanded flags. After this, user toggles
  // own the set, so later reloads must not re-seed.
  useEffect(() => {
    if (seededRef.current || collections.length === 0) return;
    seededRef.current = true;
    setOpen(new Set(expandedIds(collections)));
  }, [collections]);

  // While filtering, treat everything as expanded.
  const effectiveOpen = useMemo(
    () => (filterActive ? new Set(allContainerIds(collections)) : open),
    [filterActive, collections, open],
  );

  // Reveal the editing node by opening its ancestor containers.
  useEffect(() => {
    if (!editingId) return;
    const path = pathToItem(collections, editingId);
    if (path) setOpen((prev) => new Set([...prev, ...path]));
  }, [editingId, collections]);

  // The open overview outranks the open request. A collection id opens itself.
  // This fires once per id, so a later collections reload does not re-expand a
  // container the user collapsed. It never calls onSetExpanded.
  useEffect(() => {
    const id = revealId;
    if (!id) {
      revealedRef.current = null;
      return;
    }
    if (revealedRef.current === id) return;
    const path = pathToItem(collections, id);
    if (!path) return; // not in the tree yet (e.g. collections still loading)
    revealedRef.current = id;
    setOpen((prev) => {
      if (path.every((p) => prev.has(p))) return prev; // already open — skip the re-render
      return new Set([...prev, ...path]);
    });
  }, [revealId, collections]);

  const visible = useMemo(() => flattenVisible(collections, effectiveOpen), [collections, effectiveOpen]);

  // Scroll once the revealed row is on screen, once per id. A collection waits
  // until its body has committed. scrollIntoView on the header stops at the
  // header, so the scrollport then moves until the first child clears the
  // bottom edge. The latch stays open until that body exists.
  useEffect(() => {
    const id = revealId;
    if (!id) {
      scrolledRef.current = null;
      return;
    }
    if (scrolledRef.current === id) return;
    if (!visible.some((n) => n.id === id)) return; // wait until the row is revealed
    const el = treeRef.current?.querySelector<HTMLElement>(`[data-node-id="${CSS.escape(id)}"]`);
    if (!el) return;
    const child = firstOpenedChild(el);
    if (id === props.activeCollectionId && !child) return;
    scrolledRef.current = id;
    el.scrollIntoView({ block: "nearest" });
    const viewport = el.closest<HTMLElement>("[data-slot=scroll-area-viewport]");
    if (!viewport || !child) return;
    // Leave a gap under the opened row. A child whose bottom lands on the
    // scrollport edge is on screen and still looks clipped.
    const overflow = child.getBoundingClientRect().bottom + 16 - viewport.getBoundingClientRect().bottom;
    if (overflow > 0) viewport.scrollTop += overflow;
  }, [revealId, visible, props.activeCollectionId]);

  // Drop keyboard focus if the focused node is no longer visible (collapsed/filtered out).
  useEffect(() => {
    if (focusedId && !visible.some((n) => n.id === focusedId)) setFocusedId(null);
  }, [visible, focusedId]);

  const persistExpanded = (id: string, expanded: boolean) => {
    const path = pathToItem(collections, id);
    if (!path) return;
    const collectionId = path[0];
    const itemId = id === collectionId ? null : id;
    props.onSetExpanded(collectionId, itemId, expanded);
  };

  const setOpenId = (id: string, want: boolean) =>
    setOpen((prev) => {
      const next = new Set(prev);
      if (want) next.add(id);
      else next.delete(id);
      return next;
    });

  const toggle = (id: string) => {
    const next = !open.has(id);
    setOpenId(id, next);
    persistExpanded(id, next);
  };

  const expand = (id: string) => {
    setOpenId(id, true);
    persistExpanded(id, true);
  };

  const collapse = (id: string) => {
    setOpenId(id, false);
    persistExpanded(id, false);
  };

  useImperativeHandle(
    ref,
    () => ({
      expandAll() {
        const ids = collections.map((c) => c.id);
        setOpen((prev) => new Set([...prev, ...ids]));
        for (const id of ids) props.onSetExpanded(id, null, true);
      },
      collapseAll() {
        const ids = collections.map((c) => c.id);
        setOpen((prev) => {
          const next = new Set(prev);
          for (const id of ids) next.delete(id);
          return next;
        });
        for (const id of ids) props.onSetExpanded(id, null, false);
      },
    }),
    [collections, props.onSetExpanded],
  );

  const onKeyDown = (e: KeyboardEvent<HTMLDivElement>) => {
    if (editingId) return; // rename input owns the keyboard
    const idx = visible.findIndex((n) => n.id === focusedId);
    const cur = idx >= 0 ? visible[idx] : null;
    switch (e.key) {
      case "ArrowDown": {
        e.preventDefault();
        const n = visible[Math.min(idx + 1, visible.length - 1)] ?? visible[0];
        if (n) setFocusedId(n.id);
        break;
      }
      case "ArrowUp": {
        e.preventDefault();
        const n = visible[Math.max(idx - 1, 0)] ?? visible[0];
        if (n) setFocusedId(n.id);
        break;
      }
      case "ArrowRight":
        e.preventDefault();
        if (cur && cur.kind !== "request") expand(cur.id);
        break;
      case "ArrowLeft":
        e.preventDefault();
        if (cur && cur.kind !== "request") collapse(cur.id);
        break;
      case "Enter":
        e.preventDefault();
        if (!cur) break;
        if (cur.kind === "request") props.onOpenRequest(cur.collectionId, cur.req);
        else if (cur.kind === "collection") props.onOpenCollection(cur.collectionId);
        else toggle(cur.id);
        break;
      case "F2":
        e.preventDefault();
        if (cur) props.onEditingChange(cur.id);
        break;
    }
  };

  const clearAutoExpand = () => {
    if (autoExpandRef.current.timer) clearTimeout(autoExpandRef.current.timer);
    autoExpandRef.current = { id: null, timer: null };
  };

  // Tear down any pending auto-expand timer on unmount.
  useEffect(() => () => clearAutoExpand(), []);

  const onDragStartItem = (d: DragData) => setDrag(d);
  const onDragEndItem = () => {
    clearAutoExpand();
    setDrag(null);
    setDropHint(null);
  };
  const onDragOverRow = (target: DropTarget, zone: DropZone) => {
    if (!drag) return;
    setDropHint({ id: target.id, zone });

    // Postman-style: hovering a collapsed container during a drag auto-expands it.
    if (target.kind === "request") {
      clearAutoExpand(); // leaves never auto-expand
      return;
    }
    const isCollapsed = !effectiveOpen.has(target.id);
    if (!isCollapsed) {
      clearAutoExpand(); // already open — nothing to schedule
      return;
    }
    if (autoExpandRef.current.id === target.id) return; // timer already armed for this target
    clearAutoExpand();
    autoExpandRef.current.id = target.id;
    autoExpandRef.current.timer = setTimeout(() => {
      setOpenId(target.id, true);
      persistExpanded(target.id, true);
      autoExpandRef.current = { id: null, timer: null };
    }, AUTO_EXPAND_MS);
  };
  const onDropRow = (target: DropTarget, zone: DropZone) => {
    clearAutoExpand();
    const d = drag;
    setDrag(null);
    setDropHint(null);
    if (!d) return;
    const plan = planDrop(collections, d, target, zone);
    if (!plan) return;
    if (plan.sourceCollectionId === plan.targetCollectionId) {
      props.onMoveItem(plan.sourceCollectionId, plan.itemId, plan.parentId, plan.position);
    } else {
      props.onMoveItemAcross(
        plan.sourceCollectionId,
        plan.itemId,
        plan.targetCollectionId,
        plan.parentId,
        plan.position,
      );
    }
  };

  const cb: TreeCallbacks = {
    open: effectiveOpen,
    activeItemId: props.activeItemId,
    activeCollectionId: props.activeCollectionId,
    focusedId,
    editingId,
    onToggle: toggle,
    onEditingChange: props.onEditingChange,
    onOpenRequest: props.onOpenRequest,
    onOpenCollection: props.onOpenCollection,
    onRenameItem: props.onRenameItem,
    onRenameCollection: props.onRenameCollection,
    onDuplicateItem: props.onDuplicateItem,
    onRequestDeleteItem: (collectionId, itemId) => setDelTarget({ kind: "item", collectionId, itemId }),
    onRequestDeleteCollection: (collectionId) => setDelTarget({ kind: "collection", collectionId }),
    onExportCollection: props.onExportCollection,
    onVersionHistory: props.onVersionHistory,
    onAddRequest: props.onAddRequest,
    onAddHttpRequest: props.onAddHttpRequest,
    onAddFolder: props.onAddFolder,
    onSetPinned: props.onSetPinned,
    dragId: drag?.itemId ?? null,
    dropHint,
    onDragStartItem,
    onDragOverRow,
    onDropRow,
    onDragEndItem,
  };

  const confirmDelete = () => {
    if (!delTarget) return;
    if (delTarget.kind === "item") props.onDeleteItem(delTarget.collectionId, delTarget.itemId);
    else props.onDeleteCollection(delTarget.collectionId);
  };

  return (
    <>
      <ScrollArea className="min-h-0 flex-1">
        <div
          ref={treeRef}
          role="tree"
          tabIndex={0}
          aria-label="collections-tree"
          onKeyDown={onKeyDown}
          className="py-1 outline-none"
        >
          <SidebarMenu>
            {collections.map((c) => (
              <CollectionNode key={c.id} col={c} cb={cb} />
            ))}
          </SidebarMenu>
        </div>
      </ScrollArea>

      <ConfirmDeleteDialog
        open={delTarget !== null}
        title={delTarget?.kind === "collection"
          ? messages.catalog.versions.deleteCollection
          : delTarget && allContainerIds(collections).includes(delTarget.itemId)
            ? messages.catalog.versions.deleteFolder
            : messages.catalog.versions.deleteRequest}
        description={delTarget?.kind === "collection" ? messages.catalog.versions.deletedHint : messages.catalog.versions.deleteHint}
        onConfirm={confirmDelete}
        onOpenChange={(o) => {
          if (!o) setDelTarget(null);
        }}
      />
    </>
  );
  },
);
