import { useEffect, useRef, useState } from "react";
import { ChevronsDownUp, ChevronsUpDown, Download, FilePlus, FolderPlus, Globe, History, MoreHorizontal, Plus, Upload, X } from "lucide-react";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import { Sidebar, SidebarHeader, SidebarContent, SidebarGroupLabel } from "@/components/ui/sidebar";
import { newId } from "@/lib/ids";
import type { ItemIpc, SavedRequestIpc } from "@/ipc/client";
import { useCatalog } from "./CatalogProvider";
import { newHttpRequestDraft, newRequestDraft, openSavedRequest } from "./actions";
import { messages } from "@/lib/messages";
import { filterCollections, sortCollections, type SortKey } from "./sort";
import { SortControl } from "./SortControl";
import { CollectionTree, type CollectionTreeHandle } from "./CollectionTree";
import { exportBundle } from "./transfer";
import { useImportFlow } from "./useImportFlow";
import { CollectionHistoryDialog } from "./CollectionHistoryDialog";
import { ImportSummaryDialog } from "./ImportSummaryDialog";
import { loadUiState, patchUiState } from "./uiState";

const m = messages.catalog.sidebar;

export interface SidebarShellProps {
  /** Open a collection's overview (CollectionOverview lands in plan-07). */
  onOpenCollection?: (collectionId: string) => void;
  /** Open a saved request (default: direct `openSavedRequest`). Lets a parent guard the open. */
  onOpenRequest?: (collectionId: string, req: SavedRequestIpc) => void;
  /** Start a new request draft (default: direct `newRequestDraft`). Lets a parent guard it. */
  onAddRequest?: () => void;
  /** Start a new HTTP draft (default: direct `newHttpRequestDraft`). Lets a parent guard it. */
  onAddHttpRequest?: () => void;
  /** Id of the currently-open saved request, highlighted in the tree. */
  activeItemId?: string | null;
  /** Id of the collection whose overview is the active main panel ("in focus"), or null. */
  activeCollectionId?: string | null;
}

export function SidebarShell({
  onOpenCollection,
  onOpenRequest,
  onAddRequest,
  onAddHttpRequest,
  activeItemId = null,
  activeCollectionId = null,
}: SidebarShellProps) {
  const openRequest = onOpenRequest ?? openSavedRequest;
  const addRequest = onAddRequest ?? newRequestDraft;
  const addHttpRequest = onAddHttpRequest ?? newHttpRequestDraft;
  const cat = useCatalog();
  const importFlow = useImportFlow();
  const [filter, setFilter] = useState("");
  const [sortKey, setSortKey] = useState<SortKey>("alpha");
  const [editingId, setEditingId] = useState<string | null>(null);
  const [historyOpen, setHistoryOpen] = useState(false);
  const filterFieldRef = useRef<HTMLDivElement>(null);
  const treeRef = useRef<CollectionTreeHandle>(null);

  // Restore the persisted sort key once on mount (via the shared uiState cache).
  useEffect(() => {
    void loadUiState().then((s) => {
      if (s.sort_key) setSortKey(s.sort_key as SortKey);
    });
  }, []);

  const onChangeSort = (k: SortKey) => {
    setSortKey(k);
    void patchUiState({ sort_key: k });
  };

  const onClearFilter = () => {
    setFilter("");
    filterFieldRef.current?.querySelector("input")?.focus();
  };

  const filterActive = filter.trim().length > 0;
  const visible = sortCollections(filterCollections(cat.tree, filter), sortKey);

  const onAddFolder = (collectionId: string, parentId: string | null) => {
    const item: ItemIpc = { type: "folder", id: newId(), name: m.defaultFolderName, items: [], expanded: false };
    void cat.addItem(collectionId, parentId, item);
    setEditingId(item.id);
  };

  const onNewCollection = async () => {
    const id = await cat.createCollection(m.defaultCollectionName);
    setEditingId(id);
  };

  return (
    <Sidebar collapsible="none" style={{ "--sidebar-width": "100%" } as React.CSSProperties} className="h-full">
      <SidebarHeader className="gap-0 p-0">
        <div className="flex items-center gap-1 border-b border-border p-1.5">
          <div ref={filterFieldRef} className="relative min-w-0 flex-1">
            <Input
              value={filter}
              onChange={(e) => setFilter(e.target.value)}
              placeholder={m.filterPlaceholder}
              className={filter.length > 0 ? "h-7 pr-8 text-xs" : "h-7 text-xs"}
              aria-label={m.aria.filter}
            />
            {filter.length > 0 && (
              <Button
                type="button"
                size="icon-xs"
                variant="ghost"
                className="absolute inset-y-0 right-0.5 my-auto text-muted-foreground"
                aria-label={m.aria.clearFilter}
                title={m.aria.clearFilter}
                onClick={onClearFilter}
              >
                <X aria-hidden="true" />
              </Button>
            )}
          </div>
          <DropdownMenu>
            <DropdownMenuTrigger asChild>
              <Button size="icon-sm" variant="ghost" aria-label={m.aria.newItem} className="size-7">
                <Plus className="size-4" />
              </Button>
            </DropdownMenuTrigger>
            <DropdownMenuContent align="end">
              <DropdownMenuItem aria-label={m.aria.newRequest} onClick={() => addRequest()}>
                <FilePlus />
                {m.newRequest}
              </DropdownMenuItem>
              <DropdownMenuItem aria-label={m.aria.newHttpRequest} onClick={() => addHttpRequest()}>
                <Globe />
                {m.newHttpRequest}
              </DropdownMenuItem>
              <DropdownMenuItem aria-label={m.aria.newCollection} onClick={() => void onNewCollection()}>
                <FolderPlus />
                {m.newCollection}
              </DropdownMenuItem>
            </DropdownMenuContent>
          </DropdownMenu>
        </div>

        <div className="flex items-center justify-between border-b border-border px-2 py-1">
          <SidebarGroupLabel className="h-auto text-[10px] font-semibold uppercase tracking-wide text-muted-foreground">{m.collections}</SidebarGroupLabel>
          <div className="flex items-center gap-1">
            <Button
              size="icon-sm"
              variant="ghost"
              className="size-5 text-muted-foreground"
              aria-label={m.aria.collapseAll}
              title={m.collapseAll}
              disabled={filterActive || visible.length === 0}
              onClick={() => treeRef.current?.collapseAll()}
            >
              <ChevronsDownUp className="size-3.5" />
            </Button>
            <Button
              size="icon-sm"
              variant="ghost"
              className="size-5 text-muted-foreground"
              aria-label={m.aria.expandAll}
              title={m.expandAll}
              disabled={filterActive || visible.length === 0}
              onClick={() => treeRef.current?.expandAll()}
            >
              <ChevronsUpDown className="size-3.5" />
            </Button>
            <SortControl value={sortKey} onChange={onChangeSort} />
            <DropdownMenu>
              <DropdownMenuTrigger asChild>
                <Button size="icon-sm" variant="ghost" aria-label={m.aria.collectionActions} className="size-5 text-muted-foreground">
                  <MoreHorizontal className="size-3.5" />
                </Button>
              </DropdownMenuTrigger>
              <DropdownMenuContent align="end">
                <DropdownMenuItem aria-label={m.aria.export} onClick={() => void exportBundle(null, messages.catalog.transfer.exportFileName)}>
                  <Download />
                  {m.export}
                </DropdownMenuItem>
                <DropdownMenuItem aria-label={m.aria.import} disabled={importFlow.busy} onClick={() => void importFlow.start()}>
                  <Upload />
                  {m.import}
                </DropdownMenuItem>
                <DropdownMenuItem onSelect={() => setHistoryOpen(true)}>
                  <History />
                  {messages.catalog.versions.title}
                </DropdownMenuItem>
              </DropdownMenuContent>
            </DropdownMenu>
          </div>
        </div>
      </SidebarHeader>

      <SidebarContent className="min-h-0 overflow-hidden">
        <CollectionTree
          ref={treeRef}
          collections={visible}
          filterActive={filterActive}
          activeItemId={activeItemId ?? null}
          activeCollectionId={activeCollectionId ?? null}
          editingId={editingId}
          onEditingChange={setEditingId}
          onOpenRequest={(collectionId, req) => openRequest(collectionId, req)}
          onOpenCollection={onOpenCollection ?? (() => {})}
          // The catalog reports a failed rename itself.
          onRenameItem={(...edit) => void cat.renameItem(...edit).catch(() => {})}
          onRenameCollection={(...edit) => void cat.renameCollection(...edit).catch(() => {})}
          onDuplicateItem={cat.duplicateItem}
          onDeleteItem={cat.deleteItem}
          onDeleteCollection={cat.deleteCollection}
          onExportCollection={(id) => {
            const c = cat.tree.find((x) => x.id === id);
            void exportBundle(id, messages.catalog.transfer.collectionFileName(c?.name));
          }}
          onAddRequest={() => addRequest()}
          onAddHttpRequest={() => addHttpRequest()}
          onAddFolder={onAddFolder}
          onSetPinned={cat.setPinned}
          onMoveItem={cat.moveItem}
          onMoveItemAcross={cat.moveItemAcross}
          onSetExpanded={cat.setExpanded}
        />
      </SidebarContent>
      {historyOpen && (
        <CollectionHistoryDialog collections={cat.tree} onClose={() => setHistoryOpen(false)} />
      )}
      <ImportSummaryDialog
        open={importFlow.pending !== null}
        summary={importFlow.pending?.summary ?? null}
        onConfirm={() => void importFlow.confirm()}
        onCancel={importFlow.cancel}
      />
    </Sidebar>
  );
}
