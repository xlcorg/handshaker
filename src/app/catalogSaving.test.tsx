import { act, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type {
  CollectionEditIpc,
  CollectionIpc,
  HttpTemplateIpc,
  ItemIpc,
  SavedAuthConfigIpc,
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
    /** Creations that are committed but not answered. */
    created: [] as Array<() => void>,
    holdCreated: false,
    holdReads: false,
    reads: [] as Array<() => void>,
    pendingJournal: false,
    record: null as unknown,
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

import { WorkflowApp } from "./WorkflowApp";
import { TooltipProvider } from "@/components/ui/tooltip";
import { CatalogProvider } from "@/features/catalog/CatalogProvider";
import { catalogEdits, deepEqual } from "@/features/catalog/catalogEdits";
import { historyStore } from "@/features/history/store";
import {
  callRecord,
  httpCallRecord,
  summary,
} from "@/features/history/testFixtures";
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
      commit(
        (tree) =>
          void tree
            .find((c) => c.id === args.collectionId)!
            .items.push(args.item as ItemIpc),
      );
      if (rust.holdCreated)
        await new Promise<void>((resolve) => rust.created.push(resolve));
      return null;
    case "app_settings_get":
      return { sort_key: null, active_request: null };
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
      return rust.record;
    case "auth_effective":
      return { kind: "none" };
    default:
      return null;
  }
}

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
    holdReads: false,
    reads: [],
    pendingJournal: false,
    record: null,
  });
  rust.invoke.mockReset().mockImplementation(invoke);
  catalogEdits.reset();
  workflowStore.reset();
  historyStore.reset();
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
  const answerCreation = async () => {
    await act(async () => rust.created.shift()!());
    await wait();
  };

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

  const grpcTemplate = {
    protocol: "grpc" as const,
    ...callRecord({ request: { metadata: [] } }).call.request,
  };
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
