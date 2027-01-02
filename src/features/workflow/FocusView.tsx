import { useMemo } from "react";
import { CopyPlus, LoaderCircle, Save, TriangleAlert } from "lucide-react";
import { toast } from "sonner";
import { CallPanel } from "./CallPanel";
import { HttpPanel } from "@/features/http/HttpPanel";
import {
  useDraft,
  useDraftDirty,
  useDraftOrigin,
  workflowStore,
} from "./store";
import { draftBreadcrumb } from "./draftHeader";
import { useCatalog } from "@/features/catalog/CatalogProvider";
import { openSavedRequest } from "@/features/catalog/actions";
import { catalogEdits, editKey } from "@/features/catalog/catalogEdits";
import {
  draftNeedsSave,
  reloadDraft,
  useDraftSaveStatus,
} from "@/features/catalog/draftAutosave";
import { patchUiState } from "@/features/catalog/uiState";
import { findSavedRequest } from "@/features/catalog/treeNav";
import { isAutoName, suggestSaveTarget } from "@/features/catalog/grouping";
import { useMethodChange } from "./methodChange";
import { Button } from "@/components/ui/button";
import { Tooltip } from "@/components/ui/tooltip";
import type { Step } from "./model";
import { compactFocusRing } from "@/lib/focusRing";
import { messages } from "@/lib/messages";

const copy = messages.catalog.edits;

export interface FocusViewProps {
  /** WorkflowApp's `claimNavigation`, for the actions here that open another draft. */
  claimNavigation?: () => () => boolean;
  /** Open the Save dialog for the current unbound draft (Ctrl+S / the Save button). */
  onRequestSave?: () => void;
  /** One-click save of a method row from MethodPicker to the collection. */
  onQuickAddMethod?: (service: string, method: string) => void;
}

export function FocusView({
  claimNavigation = () => () => true,
  onRequestSave,
  onQuickAddMethod,
}: FocusViewProps = {}) {
  const draft = useDraft();
  const origin = useDraftOrigin();
  const dirty = useDraftDirty();
  const save = useDraftSaveStatus();
  const saveStopped =
    save === "failed" || save === "conflict" || save === "detached"
      ? save
      : null;
  const { tree, duplicateItem, renameItem, addItem } = useCatalog();

  // The copy is made from the saved request, so the latest edit has to be saved first.
  async function duplicate() {
    if (!origin) return;
    const isLatest = claimNavigation();
    const { collectionId, requestId } = origin;
    if (
      !(await catalogEdits.flush(
        editKey({ collectionId, field: "request", requestId }),
      ))
    )
      return;
    const item = await duplicateItem(origin.collectionId, origin.requestId);
    if (!item || item.type !== "request") return;
    toast.success(messages.workflow.focus.duplicatedAs(item.name));
    // Keep Focus when the user moved on or typed input that could not be saved.
    if (
      !isLatest() ||
      workflowStore.getState().draftOrigin !== origin ||
      draftNeedsSave()
    )
      return;
    openSavedRequest(origin.collectionId, item);
    void patchUiState({
      active_request: { collection_id: origin.collectionId, item_id: item.id },
    });
  }

  // Figma-style autoRename: when the method changes on an origin-bound request whose name
  // is still the auto-derived one (== the OLD method's name), refresh it to the NEW method's
  // name. A customized name is left untouched. Name only — never moves the request's folder.
  // The breadcrumb + tree reflect it live (pathNamesToItem reads the catalog).
  const handleMethodSelected = (
    prev: { service: string; method: string },
    next: { service: string; method: string },
  ) => {
    if (!origin) return;
    const saved = findSavedRequest(tree, origin.collectionId, origin.requestId);
    if (!saved || !isAutoName(saved.name, prev.service, prev.method)) return;
    const newName = suggestSaveTarget(next.service, next.method).requestName;
    if (newName === saved.name) return; // no-op if the auto-name is unchanged
    void renameItem(
      origin.collectionId,
      origin.requestId,
      newName,
      saved.name,
    ).catch(() => {});
  };

  function reload() {
    // Reloading a detached draft opens its saved request as a new draft.
    if (save === "detached") claimNavigation();
    void reloadDraft();
  }

  const { onSelectMethod, dialog } = useMethodChange({
    draft,
    origin,
    currentTree: () => tree,
    addItem,
    claimNavigation,
    openSaved: (collectionId, saved) => {
      openSavedRequest(collectionId, saved);
      void patchUiState({
        active_request: { collection_id: collectionId, item_id: saved.id },
      });
    },
    onMethodSelected: handleMethodSelected,
  });

  const originRows = origin
    ? tree.find((c) => c.id === origin.collectionId)?.variables
    : undefined;
  const originVars = useMemo(
    () => originRows && Object.fromEntries(originRows),
    [originRows],
  );
  const originDefaultTls = origin
    ? tree.find((c) => c.id === origin.collectionId)?.default_tls
    : undefined;

  const segments = draft ? draftBreadcrumb(draft, origin, tree) : [];
  const prefix = segments.slice(0, -1);
  const last = segments[segments.length - 1] ?? "";

  return (
    <div className="flex h-full min-h-0 flex-col">
      {draft && (
        <div className="flex h-9 items-center justify-between gap-2 border-b border-border px-3 text-xs">
          <span
            className="flex min-w-0 items-center text-muted-foreground"
            data-testid="draft-breadcrumb"
          >
            {prefix.length > 0 && (
              // Trailing separator uses a non-breaking space: a normal trailing
              // space inside a `white-space: nowrap` flex item is stripped by the
              // browser, which would glue the chevron to the last segment.
              <span className="truncate">{`${prefix.join(" › ")} › `}</span>
            )}
            <span className="flex-none">{last}</span>
          </span>
          {origin ? (
            <span className="flex items-center gap-2">
              {saveStopped ? (
                <>
                  <Button
                    size="xs"
                    variant="outline"
                    onClick={() => onRequestSave?.()}
                  >
                    {copy.saveAsCopy}
                  </Button>
                  <Button
                    size="xs"
                    variant="outline"
                    onClick={reload}
                  >
                    {copy.reloadRequest}
                  </Button>
                </>
              ) : (
                <Tooltip content={messages.workflow.focus.duplicateRequest}>
                  <button
                    type="button"
                    aria-label={messages.workflow.focus.duplicateRequest}
                    onClick={() => void duplicate().catch(() => {})}
                    className={`inline-flex h-5 w-5 items-center justify-center rounded text-muted-foreground hover:bg-accent hover:text-foreground ${compactFocusRing}`}
                  >
                    <CopyPlus className="size-3.5" />
                  </button>
                </Tooltip>
              )}
              <Tooltip
                content={
                  saveStopped ? copy.hint[saveStopped] : copy.status[save]
                }
              >
                <span
                  role="status"
                  aria-label={copy.status[save]}
                  data-testid="autosave-status"
                  className={`inline-flex h-5 items-center justify-center gap-1 ${
                    saveStopped
                      ? "text-warn"
                      : "min-w-5 text-muted-foreground/70"
                  }`}
                >
                  {saveStopped ? (
                    <>
                      <TriangleAlert className="size-3.5" />
                      {copy.status[saveStopped]}
                    </>
                  ) : save === "saving" ? (
                    <LoaderCircle className="size-3.5" />
                  ) : (
                    <Save className="size-3.5" />
                  )}
                </span>
              </Tooltip>
            </span>
          ) : (
            <button
              type="button"
              aria-label={messages.workflow.focus.save}
              onClick={() => onRequestSave?.()}
              className={`inline-flex items-center gap-1.5 rounded border border-border px-2 py-0.5 hover:bg-accent ${compactFocusRing}`}
            >
              <Save className="size-3.5" />
              {messages.workflow.focus.save}
              {dirty && (
                <span
                  data-testid="draft-dirty-dot"
                  className="ml-0.5 size-1.5 rounded-full bg-warn"
                  aria-hidden
                />
              )}
            </button>
          )}
        </div>
      )}
      <div className="min-h-0 flex-1">
        {draft?.protocol === "http" ? (
          <HttpPanel draft={draft} origin={origin} originVars={originVars} />
        ) : draft ? (
          <CallPanel
            step={draft}
            onPatch={(patch: Partial<Step>) =>
              workflowStore.updateGrpcDraft(draft.id, patch)
            }
            // Quick-add «+» saves into the open request's collection (origin). An unbound
            // draft has no target collection, so the «+» is hidden rather than silently
            // landing the method in some arbitrary collection.
            onQuickAddMethod={origin ? onQuickAddMethod : undefined}
            onSelectMethod={onSelectMethod}
            originVars={originVars}
            originDefaultTls={originDefaultTls}
            origin={origin}
          />
        ) : (
          <div className="flex h-full items-center justify-center text-sm text-muted-foreground">
            {messages.workflow.focus.noActiveRequest}
          </div>
        )}
      </div>
      {dialog}
    </div>
  );
}
