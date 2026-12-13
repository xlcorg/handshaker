import type { ItemIpc, RequestTemplateIpc, SavedRequestIpc } from "@/ipc/bindings";
import type { Draft } from "@/features/workflow/model";
import type { DraftOrigin } from "@/features/workflow/store";
import { newId } from "@/lib/ids";
import { templateOf } from "./mapping";
import type { UseCatalogTree } from "./useCatalogTree";

export interface SaveDestination {
  collectionId: string;
  parentId: string | null;
  newCollection?: string;
  newFolders?: string[];
}

type CatalogWriter = Pick<UseCatalogTree, "createCollection" | "addItem">;

/** Build pending ancestors in memory so Save publishes a single subtree. */
export async function addRequestTree(
  catalog: CatalogWriter,
  dest: SaveDestination,
  request: SavedRequestIpc,
): Promise<void> {
  const item = (dest.newFolders ?? []).reduceRight<ItemIpc>(
    (child, name) => ({ type: "folder", id: newId(), name, items: [child], expanded: false }),
    { type: "request", ...request },
  );
  if (dest.newCollection) {
    await catalog.createCollection(dest.newCollection, { id: dest.collectionId, item });
  } else {
    await catalog.addItem(dest.collectionId, dest.parentId, item);
  }
}

export async function saveNewRequest(
  catalog: CatalogWriter,
  draft: Draft,
  dest: SaveDestination & { name: string },
): Promise<string> {
  const id = newId();
  await addRequestTree(catalog, dest, {
    id,
    name: dest.name,
    last_used_at: null,
    use_count: 0,
    template: templateOf(draft),
  });
  return id;
}

/** Persist edits to an origin-bound draft. Writes only the template, so id, name and
 *  usage stay as stored. `updateItemContent` is the hook method. */
export async function autosaveDraft(
  updateItemContent: (collectionId: string, itemId: string, content: RequestTemplateIpc) => Promise<void>,
  origin: DraftOrigin,
  draft: Draft,
): Promise<void> {
  await updateItemContent(origin.collectionId, origin.requestId, templateOf(draft));
}
