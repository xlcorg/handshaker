import { useCallback, useEffect, useRef, useState } from "react";
import { Toaster } from "@/components/ui/sonner";
import { FocusView } from "@/features/workflow/FocusView";
import {
  useActiveWorkflow,
  useDraft,
  useDraftOrigin,
  workflowStore,
} from "@/features/workflow/store";
import type { SavedRequestIpc } from "@/ipc/bindings";
import { Titlebar } from "@/features/shell/Titlebar";
import { AppVersionBadge } from "@/features/shell/AppVersionBadge";
import {
  SettingsDialog,
  type SettingsSection,
} from "@/features/settings/SettingsDialog";
import { useMcpConfigOptional } from "@/features/mcp/McpConfigProvider";
import { envActiveGet } from "@/ipc/client";
import { SidebarShell } from "@/features/catalog/SidebarShell";
import { CollectionOverview } from "@/features/catalog/overview/CollectionOverview";
import { useCatalog } from "@/features/catalog/CatalogProvider";
import {
  openSavedRequest,
  newHttpRequestDraft,
  newRequestDraft,
} from "@/features/catalog/actions";
import { httpNameFromPathTail } from "@/features/http/model";
import { findSavedRequest } from "@/features/catalog/treeNav";
import { loadUiState, patchUiState } from "@/features/catalog/uiState";
import { SaveRequestDialog } from "@/features/catalog/SaveRequestDialog";
import { DiscardDraftDialog } from "@/features/catalog/DiscardDraftDialog";
import { needsDiscardConfirm } from "@/features/catalog/discardGuard";
import { addRequestTree, saveNewRequest, type SaveDestination } from "@/features/catalog/save";
import { catalogEdits } from "@/features/catalog/catalogEdits";
import { templateOf } from "@/features/catalog/mapping";
import { CatalogNotices } from "@/features/catalog/CatalogNotices";
import { bindCreatedDraft, draftNeedsSave, installDraftAutosave } from "@/features/catalog/draftAutosave";
import { findSavedLocations } from "@/features/catalog/grouping";
import { planQuickAdd } from "@/features/catalog/quickAdd";
import { CommandPalette } from "@/features/catalog/CommandPalette";
import { RecentSwitcher } from "@/features/catalog/RecentSwitcher";
import { paletteChords } from "@/features/catalog/paletteHotkey";
import { primaryChords, useChords } from "@/features/shell/hotkeys";
import { EMPTY_BODY_TEMPLATE } from "@/features/workflow/actions";
import { toast } from "sonner";
import { newId } from "@/lib/ids";
import { messages } from "@/lib/messages";
import {
  ResizablePanelGroup,
  ResizablePanel,
  ResizableHandle,
} from "@/components/ui/resizable";
import { SidebarProvider } from "@/components/ui/sidebar";
import { usePrefs, readPrefs } from "@/lib/use-prefs";
import type { PanelImperativeHandle } from "react-resizable-panels";
import { useUpdateCheck } from "@/features/updater/useUpdateCheck";
import { UpdateToast } from "@/features/updater/UpdateToast";
import { UpdaterProvider } from "@/features/updater/updaterContext";
import { useUiZoom } from "@/features/shell/zoom";
import { useWordWrapHotkey } from "@/features/shell/wordWrap";
import { installStreamReleaseRule } from "@/features/stream/releaseRule";
import { useSplitDirectionHotkey } from "@/features/shell/splitDirection";
import { useSuppressNativeContextMenu } from "@/features/shell/nativeContextMenu";
import { dismissSplash } from "@/features/shell/splash";
import { useStartupRecovery } from "@/features/shell/startupRecovery";
import { HistoryDock } from "@/features/history/HistoryDock";
import {
  openHistoryCall,
  type HistoryIntent,
} from "@/features/history/navigate";

/** One opening of the Save dialog. A save can outlive the opening that submitted it. */
interface SaveSession {
  id: number;
  /** The action to continue with once this opening has saved the draft. */
  next: (() => void) | null;
}

export function WorkflowApp() {
  const wf = useActiveWorkflow();
  const draft = useDraft();
  const activeItemId = useDraftOrigin()?.requestId ?? null;
  // The ONE shared catalog instance — feeds overview + Save dialog AND the sidebar.
  const cat = useCatalog();
  const [settingsOpen, setSettingsOpen] = useState(false);
  const [settingsSection, setSettingsSection] =
    useState<SettingsSection>("appearance");
  const mcp = useMcpConfigOptional();
  useEffect(() => {
    mcp?.registerOpenSettings(() => {
      setSettingsSection("mcp");
      setSettingsOpen(true);
    });
  }, [mcp]);
  const [panelCollectionId, setPanelId] = useState<string | null>(null);
  // Opening, switching or closing the overview leaves an editor. Hand off its latest
  // change before React unmounts it, and navigate without waiting.
  const setPanelCollectionId = useCallback((id: string | null) => {
    void catalogEdits.flush();
    setPanelId(id);
  }, []);
  const [saveOpen, setSaveOpen] = useState(false);
  const [saveSession, setSaveSession] = useState<SaveSession>({ id: 0, next: null });
  const [discardOpen, setDiscardOpen] = useState(false);
  const [paletteOpen, setPaletteOpen] = useState(false);
  const [prefs, setPref] = usePrefs();
  const update = useUpdateCheck();
  const sidebarPanelRef = useRef<PanelImperativeHandle>(null);
  // The open-request/new-draft action deferred while the discard confirm is up.
  const pendingOpenRef = useRef<(() => void) | null>(null);
  // The session of the open Save dialog, null while it is closed.
  const liveSaveRef = useRef<SaveSession | null>(null);
  // The newest session whose save is bound to a draft. An older reply must not rebind it.
  const boundSaveRef = useRef(0);
  const navigationRef = useRef(0);
  // Restore the persisted active request exactly once, after the tree first loads.
  const restoredRef = useRef(false);

  // Autosave of an origin-bound draft on every content edit (spec §6).
  useEffect(() => installDraftAutosave(), []);
  // Refresh execution revisions and effective grants after either writer commits.
  const refreshGrants = mcp?.reload;
  useEffect(() => {
    if (!refreshGrants) return;
    const timer = setTimeout(() => void refreshGrants(), 120);
    return () => clearTimeout(timer);
  }, [cat.tree, refreshGrants]);

  // Зум UI: персистентный prefs.zoom → webview.setZoom + хоткеи Ctrl+=/-/0.
  useUiZoom();
  // Глобальный Alt+Z → переключает prefs.wordWrap (перенос строк в редакторах тела).
  useWordWrapHotkey();
  // The one place Stream store entries are freed: diff of referenced stream ids after
  // every workflow-store transition → `stream_release`.
  useEffect(() => installStreamReleaseRule(), []);
  // Глобальный Alt+V / ⌥⌘V → переключает prefs.split (ориентация request/response).
  useSplitDirectionHotkey();
  // Подавляет дефолтное меню WebView (кроме текстовых полей) в prod-сборке.
  useSuppressNativeContextMenu();
  // Уведомить один раз о файлах, помещённых в карантин при старте (битый JSON → .corrupt).
  useStartupRecovery();

  // Снять стартовый оверлей #splash, как только оболочка смонтирована (маунт корня
  // = первый осмысленный кадр). Дисмисс через CSS-fade; идемпотентно (см. splash.ts).
  useEffect(() => {
    dismissSplash();
  }, []);

  // Подхватить сохранённый бэкендом активный env при старте (спека §4).
  useEffect(() => {
    void envActiveGet().then((name) => workflowStore.hydrateEnv(name));
  }, []);

  /** Take the turn of the user's latest request to navigate, at the time of the request.
   *  The result tells whether an action that had to wait may still run. Every user action
   *  that can open another draft has to claim. The draft in Focus says nothing about the
   *  order, because the startup restore or an earlier slow action can have put it there. */
  function claimNavigation(): () => boolean {
    const turn = ++navigationRef.current;
    if (liveSaveRef.current) liveSaveRef.current.next = null;
    return () => turn === navigationRef.current;
  }

  /** Open the Save dialog. One that is already open keeps its input. */
  function openSave(next: (() => void) | null = null) {
    if (liveSaveRef.current) {
      if (next) liveSaveRef.current.next = next;
      return;
    }
    const session = { id: saveSession.id + 1, next };
    liveSaveRef.current = session;
    setSaveSession(session);
    setSaveOpen(true);
  }

  // Run an open action, but confirm first if it would drop a dirty *unbound* draft (spec §6).
  function guardedRun(action: () => void) {
    const st = workflowStore.getState();
    if (needsDiscardConfirm(st.draftOrigin, st.draftDirty, draftNeedsSave())) {
      pendingOpenRef.current = action;
      setDiscardOpen(true);
    } else {
      action();
    }
  }

  function navigate(action: () => void) {
    claimNavigation();
    guardedRun(action);
  }

  // Save / new / sidebar are bubble rows (Ctrl or Cmd, Shift and Alt still match).
  // The palette is capture: Monaco treats Ctrl+K as a chord prefix unless the
  // event is stopped before it reaches the editor. Repeat is declined.
  useChords([
    ...primaryChords(["s"], {
      capture: false,
      optional: ["alt", "shift"],
      run: () => {
        const st = workflowStore.getState();
        if (st.draft && (st.draftOrigin === null || draftNeedsSave())) {
          openSave();
        }
      },
    }),
    ...primaryChords(["n"], {
      capture: false,
      optional: ["alt", "shift"],
      run: () => {
        navigate(() => {
          setPanelCollectionId(null);
          newRequestDraft();
        });
      },
    }),
    ...primaryChords(["b"], {
      capture: false,
      optional: ["alt", "shift"],
      run: () => {
        setPref("sidebar", !readPrefs().sidebar);
      },
    }),
    ...paletteChords((event) => {
      if (event.repeat) return false;
      setPaletteOpen(true);
    }),
  ]);

  // На открытии палитры освежаем дерево каталога (дёшево; гарантирует актуальные коллекции).
  useEffect(() => {
    if (paletteOpen) void cat.reload();
  }, [paletteOpen, cat.reload]);

  // Drive the imperative panel from prefs.sidebar (toggled by Ctrl/Cmd+B).
  useEffect(() => {
    const p = sidebarPanelRef.current;
    if (!p) return;
    if (prefs.sidebar) {
      if (p.isCollapsed()) p.expand();
    } else if (!p.isCollapsed()) {
      p.collapse();
    }
  }, [prefs.sidebar]);

  useEffect(() => {
    if (wf.activeStepId) setPanelCollectionId(null);
  }, [wf.activeStepId, setPanelCollectionId]);

  // Restore the last-open request once the tree is available. A draft opened before the
  // settings arrive is newer, so it stays.
  useEffect(() => {
    if (restoredRef.current || cat.tree.length === 0) return;
    restoredRef.current = true;
    void loadUiState().then((s) => {
      if (!s.active_request || workflowStore.getState().draft) return;
      const req = findSavedRequest(
        cat.tree,
        s.active_request.collection_id,
        s.active_request.item_id,
      );
      if (!req) return;
      openSavedRequest(s.active_request.collection_id, req);
    });
  }, [cat.tree]);

  const panelCollection = panelCollectionId
    ? (cat.tree.find((c) => c.id === panelCollectionId) ?? null)
    : null;

  // Save the current unbound draft as a new request, bind its origin, then run any pending open.
  async function handleSave(
    session: SaveSession,
    dest: SaveDestination & { name: string },
  ) {
    const current = workflowStore.getState().draft;
    if (!current) return;
    const id = await saveNewRequest(cat, current, dest);
    const collectionName = dest.newCollection ?? cat.tree.find(
      (c) => c.id === dest.collectionId,
    )?.name;
    // The draft can be gone after a slow save. Never bind its replacement to this copy.
    if (
      workflowStore.getState().draft?.id === current.id &&
      session.id >= boundSaveRef.current
    ) {
      boundSaveRef.current = session.id;
      bindCreatedDraft(
        {
          collectionId: dest.collectionId,
          requestId: id,
          collectionName,
          requestName: dest.name,
        },
        templateOf(current),
      );
      void patchUiState({
        active_request: { collection_id: dest.collectionId, item_id: id },
      });
    }
    await cat.reload();
    // A cancelled save must not continue the dialog that is open now.
    if (liveSaveRef.current !== session) return;
    // Input typed during the save can be in conflict by now, so check again.
    if (session.next) guardedRun(session.next);
  }

  const grpcDraft = draft?.protocol === "grpc" ? draft : null;
  const draftMethod = grpcDraft?.method ?? "";
  const defaultName =
    draft?.protocol === "http"
      ? httpNameFromPathTail(draft.template)
      : draftMethod;
  const draftAddress =
    draft?.protocol === "http"
      ? draft.template.url_template
      : (grpcDraft?.address ?? "");

  // Opening a request / starting a new draft must reveal Focus — close any open overview first.
  const openRequest = (collectionId: string, req: SavedRequestIpc) =>
    navigate(() => {
      setPanelCollectionId(null);
      openSavedRequest(collectionId, req);
      // Record the now-open request so it is restored next launch (inside the guard
      // callback → only persists on an actual open, not a cancelled discard prompt).
      void patchUiState({
        active_request: { collection_id: collectionId, item_id: req.id },
      });
    });

  // Quick «+» on a MethodPicker row: save by recommendation and open the result.
  async function quickAddMethod(service: string, method: string) {
    const isLatest = claimNavigation();
    const { draft, draftOrigin } = workflowStore.getState();
    const current = draft?.protocol === "grpc" ? draft : null;
    const address = current?.address ?? "";
    // Save into the collection of the request the user is editing (origin); a brand-new
    // unbound draft has no origin → planQuickAdd falls back to the first collection.
    const originCollectionId = draftOrigin?.collectionId ?? null;
    const plan = planQuickAdd(
      cat.tree,
      service,
      method,
      address,
      originCollectionId,
    );
    if (plan.kind === "exists") {
      const req = findSavedRequest(
        cat.tree,
        plan.location.collectionId,
        plan.location.requestId,
      );
      if (req) {
        toast.info(
          messages.workflow.toast.alreadyInCollection(
            plan.location.collectionName,
          ),
        );
        openRequest(plan.location.collectionId, req);
      }
      return;
    }
    const collectionId = plan.collectionId ?? newId();
    const saved: SavedRequestIpc = {
      id: newId(),
      name: plan.requestName,
      last_used_at: null,
      use_count: 0,
      template: {
        protocol: "grpc",
        address_template: address,
        tls_override: current?.tls ?? null,
        service,
        method,
        body_template: EMPTY_BODY_TEMPLATE,
        metadata: [],
        auth: { kind: "none" },
      },
    };
    await addRequestTree(cat, {
      collectionId,
      parentId: plan.folderId,
      newCollection: plan.collectionId ? undefined : plan.collectionName,
      newFolders: plan.folderId ? [] : [plan.folderName],
    }, saved);
    toast.success(
      messages.workflow.toast.savedTo(plan.collectionName, plan.folderName),
    );
    // The user can have opened something else during a slow save.
    if (isLatest()) openRequest(collectionId, saved);
  }

  const addRequest = () =>
    navigate(() => {
      setPanelCollectionId(null);
      newRequestDraft();
    });

  const addHttpRequest = () =>
    navigate(() => {
      setPanelCollectionId(null);
      newHttpRequestDraft();
    });

  const openCall = (id: string, intent: HistoryIntent) =>
    void openHistoryCall(id, intent, {
      tree: cat.currentTree,
      guard: guardedRun,
      claim: claimNavigation,
      revealFocus: () => setPanelCollectionId(null),
      bumpUsage: cat.bumpUsage,
    });

  return (
    <UpdaterProvider value={update}>
      <div className="flex h-screen flex-col bg-background text-foreground">
        <Titlebar
          onOpenSettings={() => setSettingsOpen(true)}
          onCheckForUpdates={update.recheck}
          updatePhase={update.phase}
          updateAvailable={update.hasUpdate}
        />

        <SidebarProvider className="min-h-0 flex-1">
          <ResizablePanelGroup
            orientation="horizontal"
            defaultLayout={{
              sidebar: prefs.sidebarPanel,
              main: 100 - prefs.sidebarPanel,
            }}
            onLayoutChanged={(layout) => {
              const pct = layout["sidebar"];
              if (prefs.sidebar && typeof pct === "number" && pct > 0)
                setPref("sidebarPanel", pct);
            }}
          >
            <ResizablePanel
              id="sidebar"
              panelRef={sidebarPanelRef}
              collapsible
              collapsedSize="0%"
              minSize="12%"
              maxSize="40%"
              defaultSize={`${prefs.sidebarPanel}%`}
            >
              <SidebarShell
                onOpenCollection={(id) => setPanelCollectionId(id)}
                onOpenRequest={openRequest}
                onAddRequest={addRequest}
                onAddHttpRequest={addHttpRequest}
                activeItemId={activeItemId}
                activeCollectionId={panelCollectionId}
              />
            </ResizablePanel>
            <ResizableHandle />
            <ResizablePanel id="main" minSize="40%">
              <HistoryDock onOpen={openCall}>
                <div className="h-full min-h-0">
                  {panelCollection ? (
                    <CollectionOverview
                      collection={panelCollection}
                      onSelectRequest={openRequest}
                      onClose={() => setPanelCollectionId(null)}
                    />
                  ) : (
                    <FocusView
                      claimNavigation={claimNavigation}
                      onRequestSave={() => openSave()}
                      onQuickAddMethod={(service, method) =>
                        void quickAddMethod(service, method).catch(() => {})
                      }
                    />
                  )}
                </div>
              </HistoryDock>
            </ResizablePanel>
          </ResizablePanelGroup>
        </SidebarProvider>

        {/* The key gives each opening its own fields and its own busy state. */}
        <SaveRequestDialog
          key={saveSession.id}
          open={saveOpen}
          onOpenChange={(o) => {
            if (o || liveSaveRef.current !== saveSession) return;
            liveSaveRef.current = null;
            setSaveOpen(false);
          }}
          collections={cat.tree}
          defaultName={defaultName}
          draftService={grpcDraft?.service ?? ""}
          draftMethod={draftMethod}
          draftAddress={draftAddress}
          onSave={(dest) => handleSave(saveSession, dest)}
          existingLocations={
            grpcDraft
              ? findSavedLocations(cat.tree, {
                  service: grpcDraft.service,
                  method: grpcDraft.method,
                  address: grpcDraft.address,
                })
              : []
          }
        />

        <DiscardDraftDialog
          open={discardOpen}
          onOpenChange={setDiscardOpen}
          onDiscard={() => {
            const a = pendingOpenRef.current;
            pendingOpenRef.current = null;
            a?.();
          }}
          onSaveFirst={() => {
            const next = pendingOpenRef.current;
            pendingOpenRef.current = null;
            setDiscardOpen(false);
            openSave(next);
          }}
        />

        <SettingsDialog
          open={settingsOpen}
          onOpenChange={setSettingsOpen}
          section={settingsSection}
          onSectionChange={setSettingsSection}
        />

        <CommandPalette
          open={paletteOpen}
          onClose={() => setPaletteOpen(false)}
          collections={cat.tree}
          onOpenRequest={(cid, req) => {
            setPaletteOpen(false);
            openRequest(cid, req);
          }}
          onOpenCollection={(cid) => {
            setPaletteOpen(false);
            setPanelCollectionId(cid);
          }}
        />

        <RecentSwitcher
          overviewId={panelCollection?.id ?? null}
          collections={cat.tree}
          onOpenRequest={openRequest}
          onOpenCollection={setPanelCollectionId}
          onRevealDraft={() => setPanelCollectionId(null)}
        />

        <UpdateToast
          phase={update.phase}
          version={update.version}
          progress={update.progress}
          manual={update.manual}
          onUpdate={update.install}
          onDismiss={update.dismiss}
        />
        <AppVersionBadge />
        <CatalogNotices />
        <Toaster />
      </div>
    </UpdaterProvider>
  );
}
