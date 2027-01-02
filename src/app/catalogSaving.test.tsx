import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type {
  CollectionEditIpc,
  CollectionIpc,
  HttpTemplateIpc,
  ItemIpc,
  SavedAuthConfigIpc,
  UiStateIpc,
} from "@/ipc/bindings";

/** The real app, queue, IPC facade and generated bindings over an in-memory Rust side. */
const rust = vi.hoisted(() => {
  type Reply = { ok: () => void; fail: (error: unknown) => void };
  const listeners = new Map<string, (event: { payload: unknown }) => void>();
  return {
    listeners,
    invoke: vi.fn(),
    revision: 0,
    tree: [] as CollectionIpc[],
    /** Commits whose reply the test releases itself. */
    held: [] as Reply[],
    hold: false,
    /** Creations that are committed but not answered. An error takes the commit back. */
    created: [] as Array<(error?: unknown) => void>,
    holdCreated: false,
    failCreate: false,
    holdReads: false,
    reads: [] as Array<() => void>,
    pendingJournal: false,
    record: null as unknown,
    settings: { sort_key: null, active_request: null } as UiStateIpc,
    /** Commands whose reply waits in `gated` until the test releases it. */
    gates: new Set<string>(),
    gated: [] as Array<() => void>,
  };
});
vi.mock("@tauri-apps/api/core", () => ({
  invoke: rust.invoke,
  Channel: class {},
}));
vi.mock("@tauri-apps/api/event", () => ({
  listen: async (
    name: string,
    listener: (event: { payload: unknown }) => void,
  ) => {
    rust.listeners.set(name, listener);
    return () => {};
  },
}));
vi.mock("@tauri-apps/api/window", () => ({
  getCurrentWindow: () => ({
    isFullscreen: vi.fn().mockResolvedValue(false),
    onResized: vi.fn().mockResolvedValue(() => {}),
  }),
}));
vi.mock("@tauri-apps/plugin-updater", () => ({
  check: vi.fn().mockResolvedValue(null),
}));
vi.mock("@/features/bodyview/BodyView", () => ({ BodyView: () => null }));
const picker = vi.hoisted(() => ({
  select: (_: { service: string; method: string; kind: "unary" }) => {},
  quickAdd: (_service: string, _method: string) => {},
}));
vi.mock("@/features/shell/MethodPicker", () => ({
  MethodPicker: ({
    onSelect,
    onQuickAdd,
  }: {
    onSelect: typeof picker.select;
    onQuickAdd: typeof picker.quickAdd;
  }) => {
    picker.select = onSelect;
    picker.quickAdd = onQuickAdd;
    return null;
  },
}));

import { WorkflowApp } from "./WorkflowApp";
import { TooltipProvider } from "@/components/ui/tooltip";
import { CatalogProvider } from "@/features/catalog/CatalogProvider";
import { catalogEdits, deepEqual } from "@/features/catalog/catalogEdits";
import { patchUiState, resetUiState } from "@/features/catalog/uiState";
import { historyStore } from "@/features/history/store";
import {
  callRecord,
  httpCallRecord,
  summary,
} from "@/features/history/testFixtures";
import { newHttpStep } from "@/features/http/model";
import { workflowStore } from "@/features/workflow/store";
import { messages } from "@/lib/messages";

const m = messages.catalog.edits;

const template = (
  over: Partial<HttpTemplateIpc> = {},
): HttpTemplateIpc & { protocol: "http" } => ({
  protocol: "http",
  method: "GET",
  url_template: "x",
  query: [],
  headers: [],
  body: { kind: "none" },
  auth: { kind: "inherit" },
  ...over,
});
const request = (id: string, name: string) => ({
  type: "request" as const,
  id,
  name,
  template: template(),
  last_used_at: null,
  use_count: 0,
});
const collection = (id: string, name: string): CollectionIpc => ({
  id,
  name,
  items: [
    request(`${id}-a`, `${name} first`),
    request(`${id}-b`, `${name} second`),
  ],
  variables: [["host", "x"]],
  auth: { kind: "none" },
  default_tls: false,
  skip_tls_verify: false,
  pinned: false,
  description: null,
  created_at: 0,
  expanded: true,
  links: [],
});

function requestOf(id: string) {
  return rust.tree
    .flatMap((c) => c.items)
    .find((i) => i.id === id) as ReturnType<typeof request>;
}
const savedUrl = (id = "c1-a") => requestOf(id).template.url_template;

/** Another writer, or the commit of this app, with its event. */
function commit(change: (tree: CollectionIpc[]) => void, event = true) {
  rust.tree = structuredClone(rust.tree);
  change(rust.tree);
  rust.revision += 1;
  const payload = {
    revision: rust.revision,
    changed_ids: rust.tree.map((c) => c.id),
    removed_ids: [],
  };
  if (event) rust.listeners.get("catalog-changed")?.({ payload });
}

function applyEdit(id: string, edit: CollectionEditIpc) {
  if (rust.pendingJournal)
    throw { type: "RecoveryRequired", message: "restart" };
  const c = rust.tree.find((root) => root.id === id);
  const item =
    edit.field === "request"
      ? c?.items.find((i) => i.id === edit.item_id)
      : undefined;
  const live =
    edit.field === "request"
      ? item?.type === "request" && item.template
      : edit.field === "tls"
        ? c && {
            default_tls: c.default_tls,
            skip_tls_verify: c.skip_tls_verify,
          }
        : c?.[edit.field];
  if (!c || live === undefined || !deepEqual(live, edit.base)) {
    throw { type: "CatalogConflict", message: "changed" };
  }
  commit((tree) => {
    const root = tree.find((r) => r.id === id)!;
    if (edit.field === "request") {
      const target = root.items.find((i) => i.id === edit.item_id);
      if (target?.type === "request") target.template = edit.next;
    } else
      Object.assign(
        root,
        edit.field === "tls" ? edit.next : { [edit.field]: edit.next },
      );
  });
}

const gate = async (command: string) => {
  if (rust.gates.has(command))
    await new Promise<void>((resolve) => rust.gated.push(resolve));
};

async function invoke(
  command: string,
  args: Record<string, unknown>,
): Promise<unknown> {
  switch (command) {
    case "catalog_snapshot": {
      const ids = args.ids as string[] | null;
      const snapshot = structuredClone({
        revision: rust.revision,
        collections: rust.tree.filter((c) => !ids || ids.includes(c.id)),
      });
      if (rust.holdReads)
        await new Promise<void>((resolve) => rust.reads.push(resolve));
      return snapshot;
    }
    case "collection_edit": {
      if (!rust.hold)
        return applyEdit(args.id as string, args.edit as CollectionEditIpc);
      return new Promise((resolve, reject) => {
        rust.held.push({
          ok: () => {
            applyEdit(args.id as string, args.edit as CollectionEditIpc);
            resolve(null);
          },
          fail: reject,
        });
      });
    }
    case "collection_add_item":
      if (rust.failCreate) throw { type: "Persistence", message: "disk" };
      commit(
        (tree) =>
          void tree
            .find((c) => c.id === args.collectionId)!
            .items.push(args.item as ItemIpc),
      );
      if (rust.holdCreated)
        await new Promise<void>((resolve, reject) => {
          rust.created.push((error) => {
            if (!error) return resolve();
            commit((tree) => {
              const root = tree.find((c) => c.id === args.collectionId)!;
              const { id } = args.item as ItemIpc;
              root.items = root.items.filter((item) => item.id !== id);
            });
            reject(error);
          });
        });
      return null;
    case "collection_duplicate_item": {
      const source = requestOf(args.itemId as string);
      const copy = { ...source, id: "copy", name: `${source.name} copy` };
      commit(
        (tree) =>
          void tree
            .find((c) => c.id === args.collectionId)!
            .items.push(structuredClone(copy)),
      );
      await gate(command);
      return copy.id;
    }
    case "app_settings_get": {
      const settings = rust.settings;
      await gate(command);
      return settings;
    }
    // Commands run concurrently, so a write takes effect whenever it gets its turn.
    case "app_settings_set":
      await gate(command);
      rust.settings = args.patch as UiStateIpc;
      return null;
    case "agent_presence_get":
      return {
        revision: 0,
        mcp_enabled: false,
        sessions: [],
        catalog_revision: rust.revision,
      };
    case "vars_resolve":
      return {
        resolved: "",
        unresolved_vars: [],
        cycle_chain: null,
        dynamic_vars: [],
      };
    case "env_list":
    case "startup_recovery_take":
      return [];
    case "history_list":
      return { revision: 1, rows: rust.record ? [summary()] : [] };
    case "history_get":
      await gate(command);
      return rust.record;
    case "auth_effective":
      return { kind: "none" };
    default:
      return null;
  }
}

const grpcTemplate = {
  protocol: "grpc" as const,
  ...callRecord({ request: { metadata: [] } }).call.request,
};
const oldCall = () =>
  httpCallRecord({
    origin: { collection_id: "c1", request_id: "c1-a" },
    request: { ...template({ url_template: "old" }) },
  });
const wait = (ms = 0) =>
  act(async () => void (await vi.advanceTimersByTimeAsync(ms)));
const edits = () =>
  rust.invoke.mock.calls
    .filter(([command]) => command === "collection_edit")
    .map(
      ([, args]) =>
        args as {
          id: string;
          edit: CollectionEditIpc;
          explicitDelete: boolean;
        },
    );
const sends = () =>
  rust.invoke.mock.calls.filter(([command]) =>
    ["http_send", "grpc_send", "stream_open"].includes(command),
  );
const urls = () =>
  edits().map(({ edit }) =>
    [edit.base, edit.next].map((t) => (t as HttpTemplateIpc).url_template),
  );
const notices = () => screen.queryAllByTestId("catalog-notice");
const draftStatus = () =>
  screen.getByTestId("autosave-status").getAttribute("aria-label");
const urlField = () =>
  screen.getByLabelText<HTMLInputElement>(messages.http.addressBar.url);
const typeUrl = (value: string) =>
  fireEvent.change(urlField(), { target: { value } });
const clickTree = async (name: string) => {
  fireEvent.click(within(screen.getByRole("tree")).getByText(name));
  await wait();
};
const answerCreation = async (error?: unknown) => {
  await act(async () => rust.created.shift()!(error));
  await wait();
};
const openTab = (name: string) => fireEvent.click(screen.getByText(name));

beforeEach(async () => {
  vi.useFakeTimers();
  Object.assign(rust, {
    revision: 0,
    tree: [collection("c1", "Alpha"), collection("c2", "Beta")],
    held: [],
    hold: false,
    created: [] as Array<() => void>,
    holdCreated: false,
    failCreate: false,
    holdReads: false,
    reads: [],
    pendingJournal: false,
    record: null,
    settings: { sort_key: null, active_request: null },
    gates: new Set<string>(),
    gated: [],
  });
  rust.invoke.mockReset().mockImplementation(invoke);
  catalogEdits.reset();
  workflowStore.reset();
  historyStore.reset();
  resetUiState();
});
afterEach(() => vi.useRealTimers());

async function start() {
  render(
    <TooltipProvider>
      <CatalogProvider>
        <WorkflowApp />
      </CatalogProvider>
    </TooltipProvider>,
  );
  await wait();
}

describe("saving a bound request", () => {
  it("1. stays at Saving until the latest text is confirmed and reopens to it", async () => {
    await start();
    await clickTree("Alpha first");
    rust.hold = true;
    typeUrl("xy");
    await wait(500);
    typeUrl("xyz");
    await wait(500);
    expect(urls()).toEqual([["x", "xy"]]);
    expect(draftStatus()).toBe(m.status.saving);

    await act(async () => rust.held.shift()!.ok());
    await wait();
    expect(urls()).toEqual([
      ["x", "xy"],
      ["xy", "xyz"],
    ]);
    expect(draftStatus()).toBe(m.status.saving);
    await act(async () => rust.held.shift()!.ok());
    await wait();
    expect(draftStatus()).toBe(m.status.saved);
    expect(savedUrl()).toBe("xyz");
    await clickTree("Alpha second");
    await clickTree("Alpha first");
    expect(urlField()).toHaveValue("xyz");
  });

  it("hands off the edit on a request switch and continues it when reopened", async () => {
    await start();
    await clickTree("Alpha first");
    rust.hold = true;
    typeUrl("xyz");
    await clickTree("Alpha second");
    expect(urlField()).toHaveValue("x");
    expect(edits()).toHaveLength(1);
    expect(edits()[0]).toMatchObject({ id: "c1", edit: { item_id: "c1-a" } });

    await clickTree("Alpha first");
    expect(urlField()).toHaveValue("xyz");
    expect(draftStatus()).toBe(m.status.saving);
    typeUrl("xyz!");
    await act(async () => rust.held.shift()!.ok());
    await wait(500);
    await act(async () => rust.held.shift()!.ok());
    await wait();
    expect(urls()).toEqual([
      ["x", "xyz"],
      ["xyz", "xyz!"],
    ]);
    expect(savedUrl()).toBe("xyz!");
    expect(savedUrl("c1-b")).toBe("x");
  });

  it("hands off the edit when a collection overview covers the retained draft", async () => {
    await start();
    await clickTree("Alpha first");
    typeUrl("xy");
    await clickTree("Beta");
    expect(screen.getByLabelText("close-overview")).toBeInTheDocument();
    expect(savedUrl()).toBe("xy");
  });

  it.each(["reload", "event"])(
    "2. an import under the same ID survives a later edit, %s first",
    async (first) => {
      await start();
      await clickTree("Alpha first");
      const draft = workflowStore.getState().draft!;
      commit((tree) => {
        (tree[0].items[0] as ReturnType<typeof request>).template.url_template =
          "imported";
      }, first === "event");
      if (first === "reload")
        await act(async () => void (await catalogEdits.refresh()));
      await wait();
      // The untouched draft follows the saved value without being replaced.
      expect(urlField()).toHaveValue("imported");
      expect(workflowStore.getState().draft!.id).toBe(draft.id);

      act(() => workflowStore.editHttpTemplate(draft.id, { method: "POST" }));
      await wait(500);
      expect(requestOf("c1-a").template).toMatchObject({
        method: "POST",
        url_template: "imported",
      });
    },
  );

  it("2. an import during typing stops the save and keeps both texts", async () => {
    await start();
    await clickTree("Alpha first");
    typeUrl("mine");
    commit((tree) => {
      (tree[0].items[0] as ReturnType<typeof request>).template.url_template =
        "imported";
    });
    await wait(5000);
    expect(edits()).toEqual([]);
    expect(savedUrl()).toBe("imported");
    expect(urlField()).toHaveValue("mine");
    expect(draftStatus()).toBe(m.status.conflict);
  });

  it("2. a stale History draft never saves over the original", async () => {
    rust.record = oldCall();
    await start();
    fireEvent.click(screen.getByTestId("history-row-open"));
    await wait();
    expect(urlField()).toHaveValue("old");
    expect(draftStatus()).toBe(m.status.detached);
    typeUrl("old edited");
    await wait(5000);
    expect(edits()).toEqual([]);

    // Leaving would lose that edit, so the app asks first.
    await clickTree("Alpha second");
    expect(screen.getByRole("alertdialog")).toBeInTheDocument();
    fireEvent.click(screen.getByText("Cancel"));
    await wait();
    fireEvent.click(screen.getByText(m.reloadRequest));
    await wait();
    expect(urlField()).toHaveValue("x");
    expect(draftStatus()).toBe(m.status.saved);
    typeUrl("xy");
    await wait(500);
    expect(savedUrl()).toBe("xy");
  });

  async function saveHistoryCopy() {
    rust.record = oldCall();
    await start();
    fireEvent.click(screen.getByTestId("history-row-open"));
    await wait();
    fireEvent.click(screen.getByText(m.saveAsCopy));
    await wait();
    const dialog = within(screen.getByRole("dialog"));
    fireEvent.change(
      dialog.getByLabelText(messages.catalog.saveDialog.requestNameLabel),
      { target: { value: "Copy" } },
    );
    fireEvent.click(dialog.getByText("Alpha"));
    fireEvent.click(dialog.getByText(messages.catalog.saveDialog.save));
    await wait();
    return rust.tree[0].items.find((item) => item.name === "Copy")!.id;
  }
  const changeCopy = (id: string) =>
    commit((tree) => {
      const copy = tree[0].items.find((item) => item.id === id);
      (copy as ReturnType<typeof request>).template.url_template = "theirs";
    });
  const typeDraftUrl = (url_template: string) =>
    act(() =>
      workflowStore.editHttpTemplate(workflowStore.getState().draft!.id, {
        url_template,
      }),
    );

  it("2. a History draft saved as a copy autosaves to the copy only", async () => {
    const copy = await saveHistoryCopy();
    expect(workflowStore.getState().draftOrigin).toMatchObject({
      collectionId: "c1",
      requestId: copy,
    });
    expect(draftStatus()).toBe(m.status.saved);
    typeUrl("old edited");
    await wait(500);
    expect(savedUrl(copy)).toBe("old edited");
    expect(savedUrl()).toBe("x");
  });

  it("2. an agent change to the copy before the creation reply survives", async () => {
    rust.holdCreated = true;
    const copy = await saveHistoryCopy();
    changeCopy(copy);
    await wait();
    await answerCreation();
    await wait(5000);
    expect(edits()).toEqual([]);
    expect(savedUrl(copy)).toBe("theirs");
    expect(urlField()).toHaveValue("theirs");
    expect(draftStatus()).toBe(m.status.saved);

    act(() =>
      workflowStore.editHttpTemplate(workflowStore.getState().draft!.id, {
        method: "POST",
      }),
    );
    await wait(500);
    expect(requestOf(copy).template).toMatchObject({
      method: "POST",
      url_template: "theirs",
    });
  });

  it("2. an edit during the creation conflicts with an agent change to the copy", async () => {
    rust.holdCreated = true;
    const copy = await saveHistoryCopy();
    typeDraftUrl("mine");
    changeCopy(copy);
    await wait();
    await answerCreation();
    await wait(5000);
    expect(edits()).toEqual([]);
    expect(savedUrl(copy)).toBe("theirs");
    expect(urlField()).toHaveValue("mine");
    expect(draftStatus()).toBe(m.status.conflict);
    expect(notices()[0]).toHaveTextContent("Copy");
  });

  it("2. an edit during the creation is saved against the created content", async () => {
    rust.holdCreated = true;
    const copy = await saveHistoryCopy();
    typeDraftUrl("mine");
    await answerCreation();
    await wait(500);
    expect(urls()).toEqual([["old", "mine"]]);
    expect(savedUrl(copy)).toBe("mine");
    expect(draftStatus()).toBe(m.status.saved);
  });

  it("2. a copy removed before the creation reply leaves an unbound draft", async () => {
    rust.holdCreated = true;
    await saveHistoryCopy();
    commit((tree) => void tree[0].items.pop());
    await wait();
    await answerCreation();
    await wait(5000);
    expect(edits()).toEqual([]);
    expect(workflowStore.getState()).toMatchObject({
      draftOrigin: null,
      draftDirty: true,
      draft: { template: { url_template: "old" } },
    });
  });

  it("3. an agent change during the delay shows Conflict and stops until reload", async () => {
    await start();
    await clickTree("Alpha first");
    typeUrl("mine");
    // No event arrives, so only the check in Rust can find the change.
    commit((tree) => {
      (tree[0].items[0] as ReturnType<typeof request>).template.method = "PUT";
    }, false);
    await wait(500);
    expect(edits()).toHaveLength(1);
    expect(draftStatus()).toBe(m.status.conflict);
    expect(requestOf("c1-a").template).toMatchObject({
      method: "PUT",
      url_template: "x",
    });

    fireEvent.click(within(notices()[0]).getByLabelText(m.dismiss));
    typeUrl("still mine");
    await wait(5000);
    expect(edits()).toHaveLength(1);
    fireEvent.click(screen.getByText(m.reloadRequest));
    await wait();
    expect(urlField()).toHaveValue("x");
    typeUrl("after reload");
    await wait(500);
    expect(requestOf("c1-a").template).toMatchObject({
      method: "PUT",
      url_template: "after reload",
    });
  });

  it("5. an unanswered save fails after 30 seconds, frees the queue and never retries", async () => {
    await start();
    await clickTree("Alpha first");
    rust.hold = true;
    typeUrl("xy");
    await wait(500);
    typeUrl("xyz");
    await wait(29_000);
    expect(draftStatus()).toBe(m.status.saving);
    await wait(1_000);
    expect(draftStatus()).toBe(m.status.failed);
    expect(notices()[0]).toHaveTextContent(
      "Save unconfirmed. Reload the collection and check your changes.",
    );

    rust.hold = false;
    await clickTree("Beta");
    fireEvent.click(screen.getAllByRole("switch")[0]);
    await wait();
    expect(rust.tree[1].default_tls).toBe(true);

    await act(async () => rust.held.shift()!.ok());
    await wait(60_000);
    expect(urls().filter(([, next]) => next?.startsWith("xy"))).toEqual([
      ["x", "xy"],
    ]);
    expect(catalogEdits.status("c1/request/c1-a")).toBe("failed");
    expect(workflowStore.getState().draft).toMatchObject({
      template: { url_template: "xyz" },
    });
  });

  it("8. closing with a newer edit saves it against the accepted one", async () => {
    await start();
    await clickTree("Alpha first");
    rust.hold = true;
    typeUrl("xy");
    await wait(500);
    typeUrl("xyz");
    await clickTree("Alpha second");
    const flushed = vi.fn();
    void catalogEdits.flush().then(flushed);
    await act(async () => rust.held.shift()!.ok());
    await wait();
    expect(urls()).toEqual([
      ["x", "xy"],
      ["xy", "xyz"],
    ]);
    expect(flushed).not.toHaveBeenCalled();
    await act(async () => rust.held.shift()!.ok());
    await wait();
    expect(flushed).toHaveBeenCalledWith(true);
    expect(savedUrl()).toBe("xyz");
  });

  it.each([
    ["rejected", { type: "Persistence", message: "disk" }],
    ["in conflict", { type: "CatalogConflict", message: "changed" }],
    ["unanswered", null],
  ])(
    "8. closing sends no replacement when the first save is %s",
    async (_, error) => {
      await start();
      await clickTree("Alpha first");
      rust.hold = true;
      typeUrl("secret-1");
      await wait(500);
      typeUrl("secret-2");
      await clickTree("Alpha second");
      const flushed = vi.fn();
      void catalogEdits.flush().then(flushed);
      if (error) await act(async () => rust.held.shift()!.fail(error));
      await wait(30_000);
      expect(edits()).toHaveLength(1);
      expect(flushed).toHaveBeenCalledWith(false);

      await wait(120_000);
      expect(notices()).toHaveLength(1);
      expect(notices()[0]).toHaveTextContent("Alpha");
      expect(notices()[0]).toHaveTextContent("Alpha first");
      expect(notices()[0]).not.toHaveTextContent("secret");
      fireEvent.click(within(notices()[0]).getByLabelText(m.dismiss));
      expect(notices()).toEqual([]);
    },
  );

  const addRow = (value: string) => {
    fireEvent.click(screen.getByLabelText("add metadata row"));
    fireEvent.change(screen.getByLabelText("metadata-key-0"), {
      target: { value: "x-id" },
    });
    fireEvent.change(screen.getByLabelText("metadata-value-0"), {
      target: { value },
    });
  };
  const rowsTab = {
    HTTP: messages.http.tabs.headers,
    gRPC: messages.workflow.requestTabs.metadata,
  };
  const requestTab = (name: string) =>
    fireEvent.click(screen.getAllByRole("tab", { name })[0]);

  it.each(["HTTP", "gRPC"] as const)(
    "7. a complete %s row is handed off when its tab changes",
    async (protocol) => {
      if (protocol === "gRPC")
        Object.assign(rust.tree[0].items[0], { template: grpcTemplate });
      await start();
      await clickTree("Alpha first");
      requestTab(rowsTab[protocol]);
      addRow("new");
      requestTab(rowsTab[protocol]);
      await wait(499);
      expect(edits()).toEqual([]);

      requestTab("Auth");
      expect(screen.getAllByRole("tab", { name: "Auth" })[0]).toHaveAttribute(
        "aria-selected",
        "true",
      );
      await wait();
      expect(edits()).toHaveLength(1);
      const row = { key: "x-id", value: "new", enabled: true };
      expect(requestOf("c1-a").template).toMatchObject(
        protocol === "HTTP" ? { headers: [row] } : { metadata: [row] },
      );
      requestTab(rowsTab[protocol]);
      await wait(5000);
      expect(edits()).toHaveLength(1);
    },
  );

  it("7. a tab change sends nothing for a detached or stopped draft", async () => {
    rust.record = oldCall();
    await start();
    fireEvent.click(screen.getByTestId("history-row-open"));
    await wait();
    requestTab(rowsTab.HTTP);
    addRow("detached");
    requestTab("Auth");
    await wait(5000);
    expect(edits()).toEqual([]);

    fireEvent.click(screen.getByText(m.reloadRequest));
    await wait();
    typeUrl("mine");
    commit((tree) => {
      (tree[0].items[0] as ReturnType<typeof request>).template.url_template =
        "theirs";
    });
    await wait();
    expect(draftStatus()).toBe(m.status.conflict);
    requestTab(rowsTab.HTTP);
    await wait(5000);
    expect(edits()).toEqual([]);
    expect(savedUrl()).toBe("theirs");
  });

  it("keeps the text of a removed request as an unbound draft", async () => {
    await start();
    await clickTree("Alpha first");
    typeUrl("mine");
    commit((tree) => void tree[0].items.shift());
    await wait(5000);
    expect(edits()).toEqual([]);
    expect(notices()[0]).toHaveTextContent("Alpha first");
    expect(workflowStore.getState()).toMatchObject({
      draftOrigin: null,
      draftDirty: true,
      draft: { template: { url_template: "mine" } },
    });
  });
});

describe("the remembered request", () => {
  const remembered = () => rust.settings.active_request?.item_id ?? null;
  const focused = () =>
    workflowStore.getState().draftOrigin?.requestId ?? null;
  const copyId = (name = "Copy") =>
    rust.tree[0].items.find((item) => item.name === name)!.id;

  /** Quit without an orderly shutdown, then launch over the same files. */
  async function restart() {
    cleanup();
    catalogEdits.reset();
    workflowStore.reset();
    historyStore.reset();
    resetUiState();
    await start();
  }
  const release = async (from: "first" | "last" = "first") => {
    await act(
      async () =>
        void (from === "first" ? rust.gated.shift() : rust.gated.pop())!(),
    );
    await wait();
  };
  const releaseAll = async () => {
    while (rust.gated.length) await release();
  };
  async function unboundDraft(url = "mine") {
    const { aria } = messages.catalog.sidebar;
    fireEvent.keyDown(screen.getByLabelText(aria.newItem), { key: "Enter" });
    fireEvent.click(screen.getByLabelText(aria.newHttpRequest));
    await wait();
    typeUrl(url);
    await wait();
  }
  const pressKey = async (key: string) => {
    fireEvent.keyDown(window, { key, ctrlKey: true });
    await wait();
  };
  const click = async (text: string, role = "dialog") => {
    fireEvent.click(within(screen.getByRole(role)).getByText(text));
    await wait();
  };
  const submitCopy = async () => {
    fireEvent.change(
      screen.getByLabelText(messages.catalog.saveDialog.requestNameLabel),
      { target: { value: "Copy" } },
    );
    await click("Alpha");
    await click(messages.catalog.saveDialog.save);
  };
  const openRecord = async () => {
    fireEvent.click(screen.getByTestId("history-row-open"));
    await wait();
  };
  const savedCall = () =>
    httpCallRecord({
      origin: { collection_id: "c1", request_id: "c1-a" },
      request: { ...template() },
    });

  it("restores the request opened last from the tree", async () => {
    await start();
    await clickTree("Alpha first");
    await clickTree("Alpha second");
    await restart();
    expect(focused()).toBe("c1-b");
  });

  it("restores a request opened from History, and the replay saves nothing", async () => {
    rust.record = savedCall();
    await start();
    await clickTree("Alpha second");
    await openRecord();
    await openRecord();
    await wait(5000);
    expect(edits()).toEqual([]);
    expect(sends()).toEqual([]);
    await restart();
    expect(focused()).toBe("c1-a");
  });

  it("restores the copy after Duplicate", async () => {
    await start();
    await clickTree("Alpha first");
    fireEvent.click(
      screen.getByLabelText(messages.workflow.focus.duplicateRequest),
    );
    await wait();
    expect(focused()).toBe("copy");
    await restart();
    expect(focused()).toBe("copy");
  });

  it("restores a draft saved as a new request", async () => {
    await start();
    await clickTree("Alpha second");
    await unboundDraft();
    await pressKey("s");
    await submitCopy();
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    expect(focused()).toBe(copyId());
    await restart();
    expect(focused()).toBe(copyId());
    expect(urlField()).toHaveValue("mine");
  });

  it("keeps the last saved request when an unbound draft is open at exit", async () => {
    await start();
    await clickTree("Alpha second");
    await pressKey("n");
    expect(focused()).toBeNull();
    await restart();
    expect(focused()).toBe("c1-b");
  });

  it("restores the destination when the draft was saved on the way to it", async () => {
    await start();
    await unboundDraft();
    await clickTree("Alpha second");
    await click("Save…", "alertdialog");
    await submitCopy();
    expect(focused()).toBe("c1-b");
    expect(savedUrl(copyId())).toBe("mine");
    await restart();
    expect(focused()).toBe("c1-b");
  });

  it("restores the destination when the draft was discarded", async () => {
    await start();
    await unboundDraft();
    await clickTree("Alpha second");
    await click("Discard", "alertdialog");
    await restart();
    expect(focused()).toBe("c1-b");
  });

  it.each(["discard", "Save"])(
    "cancelling the %s dialog keeps the draft and the remembered request",
    async (dialog) => {
      await start();
      await clickTree("Alpha first");
      await unboundDraft();
      await clickTree("Alpha second");
      if (dialog === "Save") await click("Save…", "alertdialog");
      await click("Cancel", dialog === "Save" ? "dialog" : "alertdialog");
      expect(workflowStore.getState()).toMatchObject({
        draftOrigin: null,
        draftDirty: true,
        draft: { template: { url_template: "mine" } },
      });
      expect(remembered()).toBe("c1-a");

      // The cancelled open does not come back with a later Save.
      await pressKey("s");
      await submitCopy();
      expect(focused()).toBe(copyId());
      expect(remembered()).toBe(copyId());
    },
  );

  it("remembers the new request when the open is cancelled while it is being saved", async () => {
    rust.holdCreated = true;
    await start();
    await clickTree("Alpha first");
    await unboundDraft();
    await clickTree("Alpha second");
    await click("Save…", "alertdialog");
    await submitCopy();
    await click("Cancel");
    expect(remembered()).toBe("c1-a");
    await act(async () => rust.created.shift()!());
    await wait();
    expect(focused()).toBe(copyId());
    expect(remembered()).toBe(copyId());
  });

  it("does not remember a copy whose draft was replaced before it was saved", async () => {
    rust.holdCreated = true;
    await start();
    await unboundDraft();
    await pressKey("s");
    await submitCopy();
    await click("Cancel");
    await clickTree("Alpha second");
    await click("Discard", "alertdialog");
    await act(async () => rust.created.shift()!());
    await wait();
    expect(focused()).toBe("c1-b");
    expect(remembered()).toBe("c1-b");
  });

  it("does not run an open that is still asking when an earlier save finishes", async () => {
    rust.holdCreated = true;
    await start();
    await unboundDraft();
    await pressKey("s");
    await submitCopy();
    await click("Cancel");
    await clickTree("Alpha second");
    await act(async () => rust.created.shift()!());
    await wait();
    expect(focused()).toBe(copyId());
    expect(remembered()).toBe(copyId());
    await click("Discard", "alertdialog");
    expect(focused()).toBe("c1-b");
  });

  it("a failed Save keeps the draft, and a retry continues to the destination", async () => {
    await start();
    await clickTree("Alpha first");
    await unboundDraft();
    await clickTree("Alpha second");
    await click("Save…", "alertdialog");
    rust.failCreate = true;
    await submitCopy();
    expect(screen.getByRole("dialog")).toBeInTheDocument();
    expect(workflowStore.getState()).toMatchObject({
      draftOrigin: null,
      draftDirty: true,
      draft: { template: { url_template: "mine" } },
    });
    expect(remembered()).toBe("c1-a");

    rust.failCreate = false;
    await click(messages.catalog.saveDialog.save);
    expect(focused()).toBe("c1-b");
    expect(remembered()).toBe("c1-b");
  });

  it("asks again when the saved copy conflicts before the destination opens", async () => {
    rust.holdCreated = true;
    await start();
    await unboundDraft();
    await clickTree("Alpha second");
    await click("Save…", "alertdialog");
    await submitCopy();
    act(() =>
      workflowStore.editHttpTemplate(workflowStore.getState().draft!.id, {
        url_template: "mine too",
      }),
    );
    commit((tree) => {
      (tree[0].items[2] as ReturnType<typeof request>).template.url_template =
        "theirs";
    });
    await wait();
    await act(async () => rust.created.shift()!());
    await wait();
    expect(workflowStore.getState().draft).toMatchObject({
      template: { url_template: "mine too" },
    });
    expect(focused()).toBe(copyId());
    await click("Discard", "alertdialog");
    expect(focused()).toBe("c1-b");
    expect(remembered()).toBe("c1-b");
  });

  it("a Duplicate that finishes late leaves the newer draft alone", async () => {
    await start();
    await clickTree("Alpha first");
    rust.gates.add("collection_duplicate_item");
    fireEvent.click(
      screen.getByLabelText(messages.workflow.focus.duplicateRequest),
    );
    await wait();
    await clickTree("Alpha second");
    await unboundDraft();
    await release();
    expect(requestOf("copy")).toBeDefined();
    expect(workflowStore.getState()).toMatchObject({
      draftOrigin: null,
      draft: { template: { url_template: "mine" } },
    });
    expect(remembered()).toBe("c1-b");
  });

  it("a Duplicate keeps input that stopped saving meanwhile", async () => {
    await start();
    await clickTree("Alpha first");
    rust.gates.add("collection_duplicate_item");
    fireEvent.click(
      screen.getByLabelText(messages.workflow.focus.duplicateRequest),
    );
    await wait();
    typeUrl("mine");
    commit((tree) => {
      (tree[0].items[0] as ReturnType<typeof request>).template.url_template =
        "theirs";
    });
    await wait();
    await release();
    expect(focused()).toBe("c1-a");
    expect(urlField()).toHaveValue("mine");
    expect(draftStatus()).toBe(m.status.conflict);
  });

  it.each([false, true])(
    "Create new from a stopped draft opens the copy unless input followed (%s)",
    async (typed) => {
      Object.assign(rust.tree[0].items[0], { template: grpcTemplate });
      await start();
      await clickTree("Alpha first");
      const patch = (requestJson: string) =>
        act(() =>
          workflowStore.updateGrpcDraft(workflowStore.getState().draft!.id, {
            requestJson,
          }),
        );
      patch("mine");
      commit((tree) => {
        Object.assign(tree[0].items[0], {
          template: { ...grpcTemplate, body_template: "theirs" },
        });
      });
      await wait();
      expect(draftStatus()).toBe(m.status.conflict);
      rust.holdCreated = true;
      act(() =>
        picker.select({ service: "echo.v1.Echo", method: "Other", kind: "unary" }),
      );
      await click(messages.workflow.methodChange.create, "alertdialog");
      if (typed) patch("mine later");
      await act(async () => rust.created.shift()!());
      await wait();
      expect(workflowStore.getState().draft).toMatchObject(
        typed
          ? { method: "Say", requestJson: "mine later" }
          : { method: "Other", requestJson: "mine" },
      );
      expect(remembered()).toBe(typed ? "c1-a" : copyId("Other"));
    },
  );

  it("a History call that loads late does not replace a newer open", async () => {
    rust.record = savedCall();
    rust.gates.add("history_get");
    await start();
    await openRecord();
    await clickTree("Alpha second");
    while (rust.gated.length) await release();
    expect(focused()).toBe("c1-b");
    expect(remembered()).toBe("c1-b");
  });

  /** Start with "Alpha second" remembered, the settings late, and the call of "Alpha
   *  first" clicked in an empty Focus. Resolves to the release of the call's record. */
  async function openRecordDuringStartup() {
    rust.record = savedCall();
    rust.settings = {
      sort_key: null,
      active_request: { collection_id: "c1", item_id: "c1-b" },
    };
    rust.gates.add("app_settings_get").add("history_get");
    await start();
    const settings = rust.gated.length;
    await openRecord();
    expect(focused()).toBeNull();
    // The open and the preview both ask for the record.
    const replies = rust.gated.splice(settings);
    rust.gates.clear();
    return async () => {
      await act(async () => replies.forEach((reply) => reply()));
      await wait();
    };
  }

  it.each(["settings", "record"])(
    "a History call clicked during startup opens with the %s first",
    async (first) => {
      const replyRecord = await openRecordDuringStartup();
      if (first === "record") await replyRecord();
      await releaseAll();
      if (first === "settings") {
        expect(focused()).toBe("c1-b");
        await replyRecord();
      }
      expect(focused()).toBe("c1-a");
      expect(remembered()).toBe("c1-a");
      expect(sends()).toEqual([]);
      await restart();
      expect(focused()).toBe("c1-a");
    },
  );

  it("startup still restores when the clicked History call is gone", async () => {
    const replyRecord = await openRecordDuringStartup();
    rust.record = null;
    await releaseAll();
    await replyRecord();
    expect(focused()).toBe("c1-b");
    expect(remembered()).toBe("c1-b");
  });

  it("an open after the startup restore wins over an earlier History call", async () => {
    const replyRecord = await openRecordDuringStartup();
    await releaseAll();
    await unboundDraft();
    await replyRecord();
    expect(focused()).toBeNull();
    expect(urlField()).toHaveValue("mine");
    expect(remembered()).toBe("c1-b");
  });

  it.each(["Discard", "Save…", "Cancel"])(
    "a History call that loads during a later discard prompt does not change its target, %s",
    async (choice) => {
      rust.record = savedCall();
      rust.gates.add("history_get");
      await start();
      await unboundDraft();
      await openRecord();
      await clickTree("Alpha second");
      await releaseAll();
      expect(urlField()).toHaveValue("mine");
      await click(choice, "alertdialog");
      if (choice === "Save…") await submitCopy();
      expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument();
      expect(focused()).toBe(choice === "Cancel" ? null : "c1-b");
      expect(remembered()).toBe(choice === "Cancel" ? null : "c1-b");
      if (choice === "Cancel") expect(urlField()).toHaveValue("mine");
    },
  );

  it("a History call that loads after a later open was cancelled stays closed", async () => {
    rust.record = savedCall();
    rust.gates.add("history_get");
    await start();
    await unboundDraft();
    await openRecord();
    await clickTree("Alpha second");
    await click("Cancel", "alertdialog");
    await releaseAll();
    expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument();
    expect(focused()).toBeNull();
    expect(urlField()).toHaveValue("mine");
  });

  it("a late History call asks about the dirty draft and opens on Discard", async () => {
    rust.record = savedCall();
    rust.gates.add("history_get");
    await start();
    await unboundDraft();
    await openRecord();
    await releaseAll();
    expect(focused()).toBeNull();
    await click("Discard", "alertdialog");
    expect(focused()).toBe("c1-a");
    expect(remembered()).toBe("c1-a");
  });

  it("a History call clicked during a slow quick add opens instead of its request", async () => {
    Object.assign(rust.tree[0].items[1], { template: grpcTemplate });
    rust.record = savedCall();
    rust.gates.add("history_get");
    rust.holdCreated = true;
    await start();
    await clickTree("Alpha second");
    act(() => picker.quickAdd("echo.v1.Echo", "Other"));
    await wait();
    await openRecord();
    await answerCreation();
    expect(focused()).toBe("c1-b");
    await releaseAll();
    expect(focused()).toBe("c1-a");
  });

  const creations = {
    Duplicate: {
      async begin() {
        rust.gates.add("collection_duplicate_item");
        fireEvent.click(
          screen.getByLabelText(messages.workflow.focus.duplicateRequest),
        );
        await wait();
        return rust.gated.pop()!;
      },
      createdId: () => "copy",
    },
    "Create new": {
      async begin() {
        rust.holdCreated = true;
        act(() =>
          picker.select({ service: "echo.v1.Echo", method: "Other", kind: "unary" }),
        );
        await click(messages.workflow.methodChange.create, "alertdialog");
        return rust.created.shift()!;
      },
      createdId: () => copyId("Other"),
    },
  };

  it.each(
    (["Duplicate", "Create new"] as const).flatMap((action) =>
      (["creation", "History call"] as const).flatMap((clickedLast) =>
        (["creation", "History call"] as const).map((answeredFirst) => ({
          action,
          clickedLast,
          answeredFirst,
        })),
      ),
    ),
  )(
    "$action and a History call: the $clickedLast is clicked last and opens, with the $answeredFirst answered first",
    async ({ action, clickedLast, answeredFirst }) => {
      const { begin, createdId } = creations[action];
      Object.assign(rust.tree[0].items[1], { template: grpcTemplate });
      rust.record = savedCall();
      rust.gates.add("history_get");
      await start();
      await clickTree("Alpha second");

      let replyCreation!: () => void;
      if (clickedLast === "History call") replyCreation = await begin();
      await openRecord();
      // The open and the preview both ask for the record.
      const replyRecord = rust.gated.splice(0);
      expect(replyRecord.length).toBeGreaterThan(0);
      if (clickedLast === "creation") replyCreation = await begin();
      expect(focused()).toBe("c1-b");

      const answers = [[replyCreation], replyRecord];
      if (answeredFirst === "History call") answers.reverse();
      for (const replies of answers) {
        await act(async () => replies.forEach((reply) => reply()));
        await wait();
      }

      const expected = clickedLast === "creation" ? createdId() : "c1-a";
      expect(focused()).toBe(expected);
      expect(remembered()).toBe(expected);
      expect(requestOf(createdId())).toBeDefined();
      await wait(5000);
      expect(edits()).toEqual([]);
      expect(sends()).toEqual([]);
      rust.gates.clear();
      await restart();
      expect(focused()).toBe(expected);
      expect(sends()).toEqual([]);
    },
  );

  it.each([
    { clickedLast: "History call", expected: "c1-a" },
    { clickedLast: "reload", expected: "c1-b" },
  ])(
    "a History call and a slow reload of a detached draft: the $clickedLast is clicked last and wins",
    async ({ clickedLast, expected }) => {
      rust.record = savedCall();
      rust.gates.add("history_get");
      await start();
      act(() =>
        workflowStore.setDraft(
          { ...newHttpStep(), template: template({ url_template: "old" }) },
          { collectionId: "c1", requestId: "c1-b" },
        ),
      );
      typeUrl("old edited");
      await wait();
      expect(draftStatus()).toBe(m.status.detached);
      const reload = async () => {
        rust.holdReads = true;
        fireEvent.click(screen.getByText(m.reloadRequest));
        await wait();
      };
      if (clickedLast === "History call") await reload();
      await openRecord();
      if (clickedLast === "reload") await reload();
      rust.holdReads = false;
      await act(async () => rust.reads.splice(0).forEach((reply) => reply()));
      await wait();
      expect(focused()).toBe("c1-b");
      expect(urlField()).toHaveValue("x");
      await releaseAll();
      expect(focused()).toBe(expected);
      expect(edits()).toEqual([]);
      expect(sends()).toEqual([]);
    },
  );

  it("a draft saved before its History call loads is remembered, then the call", async () => {
    rust.record = savedCall();
    rust.gates.add("history_get");
    await start();
    await unboundDraft();
    await openRecord();
    await pressKey("s");
    await submitCopy();
    expect(remembered()).toBe(copyId());
    await releaseAll();
    expect(focused()).toBe("c1-a");
    expect(remembered()).toBe("c1-a");
  });

  const nameField = () =>
    screen.getByLabelText<HTMLInputElement>(
      messages.catalog.saveDialog.requestNameLabel,
    );
  const typeName = (value: string) =>
    fireEvent.change(nameField(), { target: { value } });
  const saveButton = () =>
    within(screen.getByRole("dialog")).getByText(
      messages.catalog.saveDialog.save,
    );

  /** Submit "Copy" for an unbound draft and cancel before the reply. */
  async function cancelSlowSave() {
    rust.holdCreated = true;
    await start();
    await unboundDraft();
    await pressKey("s");
    await submitCopy();
    await click("Cancel");
  }

  /** Cancel a slow save, then choose Save… on the way elsewhere. */
  async function saveAgainOnTheWay() {
    await cancelSlowSave();
    await clickTree("Alpha second");
    await click("Save…", "alertdialog");
    typeName("Second");
    await click("Beta");
  }

  it.each(["succeeds", "fails"])(
    "a cancelled save that %s late leaves the next Save dialog alone",
    async (outcome) => {
      await saveAgainOnTheWay();
      expect(saveButton()).toBeEnabled();
      await answerCreation(
        outcome === "fails" ? { type: "Persistence", message: "disk" } : undefined,
      );
      expect(nameField()).toHaveValue("Second");
      expect(focused()).toBe(outcome === "fails" ? null : copyId());
      expect(urlField()).toHaveValue("mine");

      // The dialog still saves where the user chose, and continues to the request.
      rust.holdCreated = false;
      await click(messages.catalog.saveDialog.save);
      expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
      expect(
        rust.tree[1].items.filter((item) => item.name === "Second"),
      ).toHaveLength(1);
      expect(focused()).toBe("c1-b");
      expect(remembered()).toBe("c1-b");
    },
  );

  it("cancelling the next Save dialog after a late save opens nothing", async () => {
    await saveAgainOnTheWay();
    await answerCreation();
    await click("Cancel");
    expect(focused()).toBe(copyId());
    expect(remembered()).toBe(copyId());
  });

  it("a cancelled save that succeeds late leaves the Save dialog of another draft alone", async () => {
    await cancelSlowSave();
    await clickTree("Alpha second");
    await click("Discard", "alertdialog");
    await unboundDraft("newer");
    await clickTree("Alpha first");
    await click("Save…", "alertdialog");
    typeName("Second");
    await answerCreation();
    expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument();
    expect(nameField()).toHaveValue("Second");
    expect(urlField()).toHaveValue("newer");
    expect(focused()).toBeNull();

    rust.holdCreated = false;
    await click("Alpha");
    await click(messages.catalog.saveDialog.save);
    expect(savedUrl(copyId("Second"))).toBe("newer");
    expect(focused()).toBe("c1-a");
  });

  it("a save that is answered after a newer one does not take the draft back", async () => {
    await cancelSlowSave();
    await pressKey("s");
    typeName("Second");
    await click("Alpha");
    await click(messages.catalog.saveDialog.save);
    await act(async () => rust.created.pop()!());
    await wait();
    expect(focused()).toBe(copyId("Second"));
    await answerCreation();
    expect(focused()).toBe(copyId("Second"));
    expect(remembered()).toBe(copyId("Second"));
  });

  it("Ctrl+S in the Save dialog keeps its name and its destination", async () => {
    await start();
    await unboundDraft();
    await clickTree("Alpha second");
    await click("Save…", "alertdialog");
    typeName("Typed");
    await pressKey("s");
    expect(nameField()).toHaveValue("Typed");
    await click("Alpha");
    await click(messages.catalog.saveDialog.save);
    expect(savedUrl(copyId("Typed"))).toBe("mine");
    expect(focused()).toBe("c1-b");
  });

  it("a new request asked for during a save replaces the open it was saved for", async () => {
    rust.holdCreated = true;
    await start();
    await unboundDraft();
    await clickTree("Alpha second");
    await click("Save…", "alertdialog");
    await submitCopy();
    await pressKey("n");
    await answerCreation();
    expect(focused()).toBe(copyId());
    await click("Discard", "alertdialog");
    expect(focused()).toBeNull();
    expect(remembered()).toBe(copyId());
  });

  it("startup does not replace a draft that is already open", async () => {
    rust.settings = {
      sort_key: null,
      active_request: { collection_id: "c1", item_id: "c1-a" },
    };
    rust.gates.add("app_settings_get");
    await start();
    await unboundDraft();
    while (rust.gated.length) await release();
    expect(focused()).toBeNull();
    expect(urlField()).toHaveValue("mine");
    expect(remembered()).toBe("c1-a");
  });

  it("an open before the settings arrive survives them", async () => {
    rust.settings = {
      sort_key: "recent",
      active_request: { collection_id: "c1", item_id: "c1-a" },
    };
    rust.gates.add("app_settings_get");
    await start();
    await clickTree("Alpha second");
    while (rust.gated.length) await release();
    expect(focused()).toBe("c1-b");
    await act(() => patchUiState({ links_placement: "strip" }));
    expect(rust.settings).toMatchObject({
      sort_key: "recent",
      active_request: { item_id: "c1-b" },
    });
  });

  it("the last open wins when an earlier settings write is slower", async () => {
    await start();
    rust.gates.add("app_settings_set");
    await clickTree("Alpha first");
    await clickTree("Alpha second");
    while (rust.gated.length) await release("last");
    expect(remembered()).toBe("c1-b");
  });

  it.each([200, 550])(
    "a switch %d ms after typing shows the next request at once and saves once",
    async (ms) => {
      await start();
      await clickTree("Alpha first");
      rust.hold = true;
      typeUrl("xy");
      await wait(ms);
      fireEvent.click(
        within(screen.getByRole("tree")).getByText("Alpha second"),
      );
      expect(focused()).toBe("c1-b");
      expect(urlField()).toHaveValue("x");
      expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument();
      await wait(5000);
      await act(async () => rust.held.shift()!.ok());
      await wait(5000);
      expect(urls()).toEqual([["x", "xy"]]);
      expect([savedUrl(), savedUrl("c1-b")]).toEqual(["xy", "x"]);
      await restart();
      expect(focused()).toBe("c1-b");
    },
  );

  it("a save that fails after the switch warns and keeps the new selection", async () => {
    await start();
    await clickTree("Alpha first");
    rust.hold = true;
    typeUrl("xy");
    await wait(550);
    await clickTree("Alpha second");
    await act(async () =>
      rust.held.shift()!.fail({ type: "Persistence", message: "disk" }),
    );
    await wait(5000);
    expect(notices()[0]).toHaveTextContent("Alpha first");
    expect(edits()).toHaveLength(1);
    expect(focused()).toBe("c1-b");
    expect(urlField()).toHaveValue("x");
    expect(remembered()).toBe("c1-b");
  });
});

describe("saving collection settings", () => {
  async function openAuth() {
    await clickTree("Alpha");
    openTab("Authorization");
    await wait();
    fireEvent.click(screen.getByText("Bearer"));
    fireEvent.change(screen.getByPlaceholderText("BEARER_TOKEN_VAR"), {
      target: { value: "TOKEN" },
    });
  }
  const savedAuth = (i: number) =>
    rust.tree[i].auth as Extract<SavedAuthConfigIpc, { kind: "env_var" }>;

  it("7. an Auth edit is saved once when the tab changes before the delay", async () => {
    await start();
    await openAuth();
    expect(edits()).toEqual([]);
    rust.hold = true;
    openTab("Variables");
    expect(screen.getByDisplayValue("host")).toBeInTheDocument();
    const results = [catalogEdits.flush(), catalogEdits.flush()];
    await wait();
    expect(edits()).toHaveLength(1);
    await clickTree("Beta");
    await act(async () => rust.held.shift()!.ok());
    await wait(5000);
    expect(await Promise.all(results)).toEqual([true, true]);
    expect(edits()).toHaveLength(1);
    expect(savedAuth(0).env_var).toBe("TOKEN");
    expect(rust.tree[1].auth).toEqual({ kind: "none" });
  });

  it("keeps Auth input across tabs after a failed save", async () => {
    await start();
    await openAuth();
    rust.hold = true;
    openTab("Variables");
    await wait();
    await act(async () =>
      rust.held.shift()!.fail({ type: "Persistence", message: "disk" }),
    );
    await wait();
    expect(screen.getByTestId("overview-save-status")).toHaveTextContent(
      m.status.failed,
    );
    openTab("Authorization");
    await wait();
    expect(screen.getByPlaceholderText("BEARER_TOKEN_VAR")).toHaveValue(
      "TOKEN",
    );
  });

  it("4. a rejection after the editor closed names the target until dismissed", async () => {
    await start();
    await openAuth();
    rust.hold = true;
    fireEvent.click(screen.getByLabelText("close-overview"));
    await wait();
    expect(screen.queryByLabelText("close-overview")).toBeNull();
    await act(async () =>
      rust.held
        .shift()!
        .fail({ type: "Persistence", message: "TOKEN on disk" }),
    );
    await wait(120_000);
    expect(notices()).toHaveLength(1);
    expect(notices()[0]).toHaveTextContent("Alpha");
    expect(notices()[0]).toHaveTextContent("Authorization");
    expect(notices()[0]).not.toHaveTextContent("TOKEN");
    fireEvent.click(within(notices()[0]).getByText(m.reload));
    await wait();
    expect(notices()).toEqual([]);
  });

  it("6. a pending journal pauses every later write and explains the restart", async () => {
    await start();
    await openAuth();
    rust.pendingJournal = true;
    await wait(500);
    expect(notices()).toHaveLength(1);
    expect(notices()[0]).toHaveTextContent(m.recovery);
    expect(within(notices()[0]).queryByText(m.reload)).toBeNull();
    await clickTree("Beta first");
    typeUrl("xy");
    await wait(5000);
    expect(edits()).toHaveLength(1);
    expect(draftStatus()).toBe(m.status.failed);
    expect(notices()).toHaveLength(1);
  });

  it("6. a failure without a pending journal leaves other collections writable", async () => {
    await start();
    await openAuth();
    rust.hold = true;
    await wait(500);
    await act(async () =>
      rust.held.shift()!.fail({ type: "Persistence", message: "rolled back" }),
    );
    rust.hold = false;
    await clickTree("Beta first");
    typeUrl("xy");
    await wait(500);
    expect(savedUrl("c2-a")).toBe("xy");
  });

  it("follows a change by another writer in an untouched setting only", async () => {
    await start();
    await clickTree("Alpha");
    openTab("Variables");
    const name = screen.getByDisplayValue("host");
    commit((tree) => void (tree[0].description = "elsewhere"));
    await wait();
    expect(screen.getByDisplayValue("host")).toBe(name);
    commit((tree) => void (tree[0].variables = [["host", "theirs"]]));
    await wait();
    expect(screen.getByDisplayValue("theirs")).toBeInTheDocument();

    fireEvent.change(screen.getByDisplayValue("theirs"), {
      target: { value: "mine" },
    });
    await wait(500);
    expect(rust.tree[0]).toMatchObject({
      variables: [["host", "mine"]],
      description: "elsewhere",
    });
  });

  const overview = messages.catalog.overview;
  const inputs = {
    name: {
      open: () =>
        fireEvent.click(screen.getByRole("button", { name: "Alpha" })),
      field: () => document.querySelector<HTMLElement>("input.font-semibold"),
      confirm: () => fireEvent.keyDown(inputs.name.field()!, { key: "Enter" }),
    },
    description: {
      open: () => fireEvent.click(screen.getByText(overview.description.add)),
      field: () =>
        screen.queryByPlaceholderText(overview.description.placeholder),
      confirm: () =>
        fireEvent.click(screen.getByText(overview.description.save)),
    },
  };
  const type = (field: "name" | "description", value: string) => {
    inputs[field].open();
    fireEvent.change(inputs[field].field()!, { target: { value } });
  };

  it.each(["name", "description"] as const)(
    "drops an unconfirmed %s instead of taking it to another collection",
    async (field) => {
      await start();
      await clickTree("Alpha");
      type(field, "for Alpha");
      await clickTree("Beta");
      expect(inputs[field].field()).toBeNull();
      await wait(5000);
      expect(edits()).toEqual([]);

      await clickTree("Alpha");
      type(field, "confirmed");
      inputs[field].confirm();
      await clickTree("Beta");
      await wait();
      expect(rust.tree[0][field]).toBe("confirmed");
      expect(rust.tree[1]).toMatchObject({ name: "Beta", description: null });
    },
  );

  it.each(["name", "description"] as const)(
    "3. confirming a %s typed over an older value reports a conflict",
    async (field) => {
      await start();
      await clickTree("Alpha");
      type(field, "my draft");
      commit((tree) => void (tree[0][field] = "external"));
      await wait();
      expect(inputs[field].field()).toHaveValue("my draft");
      inputs[field].confirm();
      await wait(5000);
      expect(edits()).toEqual([]);
      expect(rust.tree[0][field]).toBe("external");
      expect(screen.getByTestId("overview-save-status")).toHaveTextContent(
        m.status.conflict,
      );
      expect(screen.getByText("my draft")).toBeInTheDocument();

      fireEvent.click(within(notices()[0]).getByText(m.reload));
      await wait();
      expect(screen.getAllByText("external").length).toBeGreaterThan(0);
      expect(screen.queryByText("my draft")).toBeNull();
    },
  );

  it("3. cancelling an input shows another writer's newer value without a conflict", async () => {
    await start();
    await clickTree("Alpha");
    type("name", "my draft");
    commit((tree) => void (tree[0].name = "external"));
    await wait();
    fireEvent.keyDown(inputs.name.field()!, { key: "Escape" });
    await wait(5000);
    expect(
      screen.getByRole("button", { name: "external" }),
    ).toBeInTheDocument();
    expect(edits()).toEqual([]);
    expect(notices()).toEqual([]);
  });

  it("3. an import that only reorders integer variable names conflicts", async () => {
    rust.tree[0].variables = [
      ["2", "a"],
      ["host", "x"],
    ];
    await start();
    await clickTree("Alpha");
    openTab("Variables");
    fireEvent.change(screen.getByDisplayValue("x"), {
      target: { value: "mine" },
    });
    commit((tree) => void tree[0].variables.reverse());
    await wait(5000);
    expect(edits()).toEqual([]);
    expect(rust.tree[0].variables).toEqual([
      ["host", "x"],
      ["2", "a"],
    ]);
    expect(screen.getByTestId("overview-save-status")).toHaveTextContent(
      m.status.conflict,
    );

    fireEvent.click(within(notices()[0]).getByText(m.reload));
    await wait();
    fireEvent.change(screen.getByDisplayValue("x"), {
      target: { value: "mine" },
    });
    await wait(500);
    expect(rust.tree[0].variables).toEqual([
      ["host", "mine"],
      ["2", "a"],
    ]);
  });

  it("saves the complete rows, and a name cleared while leaving does not delete its variable", async () => {
    await start();
    await clickTree("Alpha");
    openTab("Variables");
    fireEvent.click(screen.getByText("Add variable"));
    fireEvent.change(screen.getAllByPlaceholderText("value")[1], {
      target: { value: "orphan" },
    });
    fireEvent.change(screen.getByDisplayValue("x"), {
      target: { value: "xy" },
    });
    await wait(500);
    expect(rust.tree[0].variables).toEqual([["host", "xy"]]);
    expect(screen.getByTestId("overview-save-status")).toHaveTextContent(
      m.status.incomplete,
    );

    fireEvent.change(screen.getByDisplayValue("host"), {
      target: { value: "" },
    });
    fireEvent.click(screen.getByLabelText("close-overview"));
    await wait(5000);
    expect(rust.tree[0].variables).toEqual([["host", "xy"]]);
    expect(notices()).toEqual([]);
  });

  const overviewTab = (name: "auth" | "variables") =>
    screen.getByRole("button", {
      name: new RegExp(`^${messages.catalog.overview.tabs[name]}`),
    });

  const tokenField = () => screen.getByPlaceholderText("BEARER_TOKEN_VAR");
  const typeToken = (value: string) =>
    fireEvent.change(tokenField(), { target: { value } });
  const tokens = () =>
    edits().map(({ edit }) => (edit.next as { env_var?: string }).env_var);
  async function openSavedAuth() {
    rust.tree[0].auth = {
      kind: "env_var",
      env_var: "V4_INITIAL",
      header_name: "authorization",
      prefix: "Bearer ",
      environments: [],
    };
    await start();
    await clickTree("Alpha");
    fireEvent.click(overviewTab("auth"));
    expect(tokenField()).toHaveValue("V4_INITIAL");
  }

  describe.each([
    ["without navigation", false],
    ["after a click on the active tab", true],
  ])("7. typing %s", (_, reselect) => {
    it("keeps a temporary variable name within the typing delay", async () => {
      const saved: CollectionIpc["variables"] = [
        ["host", "revised"],
        ["2", "two"],
      ];
      rust.tree[0].variables = structuredClone(saved);
      await start();
      await clickTree("Alpha");
      fireEvent.click(overviewTab("variables"));
      fireEvent.click(screen.getByText("Add variable"));
      const names = () =>
        screen.getAllByPlaceholderText<HTMLInputElement>(
          messages.catalog.overview.variables.namePlaceholder,
        );
      fireEvent.change(names()[2], { target: { value: "host" } });
      await wait(750);
      expect(screen.getByTestId("overview-save-status")).toHaveTextContent(
        m.status.incomplete,
      );
      expect(edits()).toEqual([]);

      const first = names()[0];
      fireEvent.change(first, { target: { value: "t" } });
      await wait(36);
      if (reselect) fireEvent.click(overviewTab("variables"));
      await wait(70);
      expect(names()[0]).toBe(first);
      fireEvent.change(first, { target: { value: "" } });
      fireEvent.click(screen.getByLabelText("close-overview"));
      await wait(5000);
      await clickTree("Alpha");
      fireEvent.click(overviewTab("variables"));
      expect(names().map((input) => input.value)).toEqual(["host", "2"]);
      expect(edits()).toEqual([]);
      expect(rust.tree[0].variables).toEqual(saved);
      expect(rust.revision).toBe(0);
    });

    it.each([
      ["saves only the final Auth value", "V4_FINAL", ["V4_FINAL"]],
      ["saves nothing for a reverted Auth value", "V4_INITIAL", []],
    ])("%s", async (_, final, expected) => {
      await openSavedAuth();
      typeToken("V4_INTERMEDIATE");
      await wait(37);
      if (reselect) fireEvent.click(overviewTab("auth"));
      await wait(76);
      typeToken(final);
      await wait(499);
      expect(edits()).toEqual([]);
      await wait(1);
      expect(tokens()).toEqual(expected);
      await wait(5000);
      expect(tokens()).toEqual(expected);
      expect(savedAuth(0).env_var).toBe(final);
    });
  });

  it("7. a real tab change after a click on the active tab saves the edit once", async () => {
    await openSavedAuth();
    rust.hold = true;
    typeToken("V4_FINAL");
    await wait(37);
    fireEvent.click(overviewTab("auth"));
    await wait(76);
    expect(edits()).toEqual([]);

    fireEvent.click(overviewTab("variables"));
    // The save is still unanswered when the new tab shows.
    expect(screen.getByDisplayValue("host")).toBeInTheDocument();
    await wait();
    expect(tokens()).toEqual(["V4_FINAL"]);
    expect(edits()[0].id).toBe("c1");
    await act(async () => rust.held.shift()!.ok());
    await wait(5000);
    expect(edits()).toHaveLength(1);
    expect(savedAuth(0).env_var).toBe("V4_FINAL");
  });

  it("ignores a snapshot that was read before a newer save", async () => {
    await start();
    await clickTree("Alpha");
    rust.holdReads = true;
    fireEvent.focus(window);
    await wait();
    fireEvent.click(screen.getAllByRole("switch")[0]);
    await wait();
    // The save waits for the read, so the older snapshot cannot land on top of it.
    expect(edits()).toEqual([]);
    rust.holdReads = false;
    await act(async () => rust.reads.shift()!());
    await wait();
    expect(rust.tree[0].default_tls).toBe(true);
    expect(screen.getAllByRole("switch")[0]).toBeChecked();
    expect(notices()).toEqual([]);
  });
});
