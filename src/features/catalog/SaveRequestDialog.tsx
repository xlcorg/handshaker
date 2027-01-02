import { useEffect, useRef, useState } from "react";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import type { CollectionIpc, ItemIpc } from "@/ipc/bindings";
import type { SaveDestination } from "./save";
import type { SaveLocation } from "./grouping";
import { suggestSaveTarget } from "./grouping";
import { CollectionPicker, type PickTarget } from "./CollectionPicker";
import { newId } from "@/lib/ids";
import { defaultPickTarget, pickerTree, type PendingFolder, type PendingCollection } from "./savePicker";
import { messages } from "@/lib/messages";

const DEFAULT_NEW_COLLECTION_NAME = "New Collection";

/** Find a folder by id anywhere in a flat items list (recursive). */
function findFolderById(items: ItemIpc[], id: string): ItemIpc | null {
  for (const item of items) {
    if (item.id === id) return item;
    if (item.type === "folder") {
      const found = findFolderById(item.items, id);
      if (found) return found;
    }
  }
  return null;
}

export interface SaveRequestDialogProps {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  /** Full catalog tree (collections with items). */
  collections: CollectionIpc[];
  /** Initial request name (method short name). */
  defaultName: string;
  /** gRPC service/method of the draft — drives the recommendation chip. */
  draftService: string;
  draftMethod: string;
  draftAddress: string;
  onSave: (args: SaveDestination & { name: string }) => Promise<void>;
  /** When true the request already belongs to a collection; only the Name field is shown. */
  originBound?: boolean;
  /** Existing saved copies of this call (display-only "already saved in" hint). */
  existingLocations?: SaveLocation[];
}

export function SaveRequestDialog(props: SaveRequestDialogProps) {
  const { open, onOpenChange, collections, defaultName, onSave, draftService, draftMethod, draftAddress, originBound, existingLocations } = props;
  const [name, setName] = useState(defaultName);
  const [query, setQuery] = useState("");
  const [target, setTarget] = useState<PickTarget | null>(null);
  const [busy, setBusy] = useState(false);
  const [pendingFolders, setPendingFolders] = useState<PendingFolder[]>([]);
  const [pendingCollections, setPendingCollections] = useState<PendingCollection[]>([]);
  const [addingKind, setAddingKind] = useState<"collection" | "folder" | null>(null);
  const [newName, setNewName] = useState("");

  const prevOpenRef = useRef(false);
  useEffect(() => {
    if (open && !prevOpenRef.current) {
      setName(defaultName);
      setQuery("");
      setPendingFolders([]);
      setPendingCollections([]);
      setAddingKind(null);
      setNewName("");
      setTarget(defaultPickTarget(collections, draftAddress));
    }
    prevOpenRef.current = open;
  }, [open, defaultName, collections, draftAddress]);

  const reco = draftService && draftMethod ? suggestSaveTarget(draftService, draftMethod) : null;
  const tree = pickerTree(collections, pendingCollections, pendingFolders);
  const selectedCollection = target ? tree.find((c) => c.id === target.collectionId) ?? null : null;

  const selectedNodeName: string = (() => {
    if (!target) return "";
    if (target.parentId && selectedCollection) {
      const folder = findFolderById(selectedCollection.items, target.parentId);
      if (folder) return folder.name;
    }
    return selectedCollection?.name ?? "";
  })();

  function applyReco() {
    if (!reco) return;
    if (!target) {
      // No collection exists yet — create a pending collection and pending folder.
      const colTempId = newId();
      setPendingCollections((prev) => [...prev, { tempId: colTempId, name: DEFAULT_NEW_COLLECTION_NAME }]);
      const folderTempId = newId();
      setPendingFolders((prev) => [
        ...prev,
        { tempId: folderTempId, collectionId: colTempId, parentId: null, name: reco.folderName },
      ]);
      setTarget({ collectionId: colTempId, parentId: folderTempId });
      return;
    }
    const collection = tree.find((c) => c.id === target.collectionId);
    if (!collection) return;
    // Reuse an existing root folder of the same name.
    const existing = collection.items.find(
      (it) => it.type === "folder" && it.name === reco.folderName,
    );
    if (existing) {
      setTarget({ collectionId: target.collectionId, parentId: existing.id });
      return;
    }
    const tempId = newId();
    setPendingFolders((prev) => [
      ...prev,
      { tempId, collectionId: target.collectionId, parentId: null, name: reco.folderName },
    ]);
    setTarget({ collectionId: target.collectionId, parentId: tempId });
  }

  function commitNew() {
    const trimmed = newName.trim();
    if (!trimmed) return;
    if (addingKind === "collection") {
      const tempId = newId();
      setPendingCollections((prev) => [...prev, { tempId, name: trimmed }]);
      setTarget({ collectionId: tempId, parentId: null });
    } else if (addingKind === "folder") {
      if (!target) return; // structural invariant: the folder button only renders when target != null
      const tempId = newId();
      setPendingFolders((prev) => [
        ...prev,
        { tempId, collectionId: target.collectionId, parentId: target.parentId, name: trimmed },
      ]);
      setTarget({ collectionId: target.collectionId, parentId: tempId });
    } else {
      return; // addingKind === null: nothing to commit
    }
    setAddingKind(null);
    setNewName("");
  }

  async function submit() {
    if (!name.trim()) return;
    if (originBound) {
      setBusy(true);
      try {
        await onSave({ collectionId: "", parentId: null, name: name.trim() });
        onOpenChange(false);
      } finally {
        setBusy(false);
      }
      return;
    }
    if (!target) return;
    setBusy(true);
    try {
      const pendingRoot = pendingCollections.find((c) => c.tempId === target.collectionId);
      const folders: string[] = [];
      let parentId = target.parentId;
      // Only include ancestors of the selected folder. Never persist abandoned branches.
      while (parentId) {
        const pending = pendingFolders.find((f) => f.tempId === parentId);
        if (!pending) break;
        folders.unshift(pending.name);
        parentId = pending.parentId;
      }
      await onSave({
        collectionId: target.collectionId,
        parentId,
        name: name.trim(),
        ...(pendingRoot && { newCollection: pendingRoot.name }),
        ...(folders.length > 0 && { newFolders: folders }),
      });
      onOpenChange(false);
    } finally {
      setBusy(false);
    }
  }

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="flex h-[80vh] max-w-[640px] flex-col">
        <DialogHeader>
          <DialogTitle>{messages.catalog.saveDialog.title(originBound === true)}</DialogTitle>
          <DialogDescription className="sr-only">
            {messages.catalog.saveDialog.description(originBound === true)}
          </DialogDescription>
        </DialogHeader>

        <div className="grid gap-1.5">
          <Label htmlFor="save-name" className="text-xs">{messages.catalog.saveDialog.requestNameLabel}</Label>
          <Input
            id="save-name"
            aria-label={messages.catalog.saveDialog.requestNameLabel}
            value={name}
            onChange={(e) => setName(e.target.value)}
            placeholder={messages.catalog.saveDialog.defaultRequestName}
            autoFocus
          />
        </div>

        {!originBound && (
          <>
            {reco && reco.folderName && (
              <div className="rounded-md border border-info/60 bg-info/10 px-2.5 py-2 text-xs">
                <div className="mb-0.5 text-info">{messages.catalog.saveDialog.recommendationTitle}</div>
                <div className="flex items-center justify-between gap-2">
                  <span className="font-mono text-foreground">
                    {(selectedCollection?.name ?? DEFAULT_NEW_COLLECTION_NAME) + " / " + reco.folderName + " / " + name.trim()}
                  </span>
                  <Button size="sm" variant="secondary" onClick={applyReco}>{messages.catalog.saveDialog.addToRecommended}</Button>
                </div>
              </div>
            )}

            {existingLocations && existingLocations.length > 0 && (
              <div className="text-[11px] text-muted-foreground">
                Already saved in:
                <ul className="mt-0.5 list-disc pl-4">
                  {existingLocations.map((loc) => (
                    <li key={loc.requestId} className="font-mono">
                      {[loc.collectionName, ...loc.folderPath].join(" › ")}
                    </li>
                  ))}
                </ul>
              </div>
            )}

            <Input
              aria-label="Search collections"
              placeholder={messages.catalog.saveDialog.searchCollectionOrFolder}
              value={query}
              onChange={(e) => setQuery(e.target.value)}
            />

            <CollectionPicker collections={tree} query={query} value={target} onChange={setTarget} />

            <div className="flex items-center gap-2">
              {addingKind !== null ? (
                <>
                  <Input
                    aria-label="New node name"
                    autoFocus
                    value={newName}
                    onChange={(e) => setNewName(e.target.value)}
                    onKeyDown={(e) => {
                      if (e.key === "Enter") commitNew();
                      if (e.key === "Escape") { setAddingKind(null); setNewName(""); }
                    }}
                    placeholder={messages.catalog.saveDialog.nameLabel}
                    className="h-7 text-xs"
                  />
                  <Button size="sm" onClick={commitNew}>{messages.catalog.saveDialog.add}</Button>
                  <Button size="sm" variant="ghost" onClick={() => { setAddingKind(null); setNewName(""); }}>{messages.catalog.saveDialog.cancel}</Button>
                </>
              ) : (
                <>
                  <button
                    type="button"
                    className="text-[11px] text-muted-foreground hover:text-foreground"
                    onClick={() => setAddingKind("collection")}
                  >
                    ＋ New collection
                  </button>
                  {target && (
                    <button
                      type="button"
                      className="text-[11px] text-muted-foreground hover:text-foreground"
                      onClick={() => setAddingKind("folder")}
                    >
                      {`＋ New folder in "${selectedNodeName}"`}
                    </button>
                  )}
                </>
              )}
            </div>
          </>
        )}

        <DialogFooter>
          <Button variant="outline" onClick={() => onOpenChange(false)}>{messages.catalog.saveDialog.cancel}</Button>
          <Button onClick={() => void submit().catch(() => {})} disabled={busy || (!originBound && !target)}>{messages.catalog.saveDialog.save}</Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
