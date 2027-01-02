import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { CatalogChanged, CollectionEditIpc, CollectionIpc, ItemIpc } from "@/ipc/bindings";

/** A backend that checks the base of a rename as Rust does. */
const backend = vi.hoisted(() => ({
  revision: 1,
  roots: [] as CollectionIpc[],
  blocked: null as string | null,
  change: (_: CatalogChanged) => {},
}));
const shared = vi.hoisted(() => ({ catalog: null as unknown }));

vi.mock("@/ipc/client", () => ({
  agentPresenceGet: vi.fn(async () => ({ catalog_revision: backend.revision })),
  ipc: {
    catalogSnapshot: vi.fn(async (ids: string[] | null) => ({
      revision: backend.revision,
      collections: backend.roots.filter((c) => !ids || ids.includes(c.id)),
    })),
    collectionEdit: vi.fn(async (id: string, edit: CollectionEditIpc) => {
      if (backend.blocked) throw { type: backend.blocked, message: "blocked" };
      const live = backend.roots.find((c) => c.id === id);
      if (edit.field !== "name" || live?.name !== edit.base) throw { type: "CatalogConflict", message: "stale" };
      commit(id, { name: edit.next });
    }),
    collectionRenameItem: vi.fn(async (id: string, itemId: string, name: string, base: string) => {
      if (backend.blocked) throw { type: backend.blocked, message: "blocked" };
      const live = itemOf(itemId);
      if (!live) throw { type: "InvalidTarget", message: "missing" };
      if (live.name !== base) throw { type: "CatalogConflict", message: "stale" };
      commit(id, { items: patchItem(itemId, { name }) });
    }),
  },
}));
vi.mock("@/ipc/events", () => ({
  onCatalogChanged: vi.fn(async (fn: (event: CatalogChanged) => void) => {
    backend.change = fn;
    return () => {};
  }),
  onAgentPresenceChanged: vi.fn(async () => () => {}),
}));
vi.mock("@/ipc/collectionHistory", () => ({ collectionHistory: { list: vi.fn(async () => []) } }));
vi.mock("@tauri-apps/plugin-dialog", () => ({ save: vi.fn(), open: vi.fn() }));
vi.mock("sonner", () => ({ toast: { success: vi.fn(), error: vi.fn() } }));
vi.mock("./actions", () => ({ openSavedRequest: vi.fn(), newRequestDraft: vi.fn(), newHttpRequestDraft: vi.fn() }));
vi.mock("./uiState", () => ({
  loadUiState: vi.fn(async () => ({ sort_key: null, active_request: null })),
  patchUiState: vi.fn(async () => {}),
  readUiState: vi.fn(() => ({ sort_key: null, active_request: null })),
}));
vi.mock("./CatalogProvider", () => ({ useCatalog: () => shared.catalog }));

import { toast } from "sonner";
import { SidebarProvider } from "@/components/ui/sidebar";
import { ipc } from "@/ipc/client";
import { messages } from "@/lib/messages";
import { CatalogNotices } from "./CatalogNotices";
import { SidebarShell } from "./SidebarShell";
import { catalogEdits } from "./catalogEdits";
import { useCatalogTree } from "./useCatalogTree";

const m = messages.catalog.edits;

function commit(id: string, patch: Partial<CollectionIpc>) {
  backend.roots = backend.roots.map((c) => (c.id === id ? { ...c, ...patch } : c));
  backend.revision += 1;
  backend.change({ revision: backend.revision, changed_ids: [id], removed_ids: [] });
}

const itemOf = (id: string) => backend.roots[0].items.find((item) => item.id === id);
const patchItem = (id: string, patch: object) =>
  backend.roots[0].items.map((item) => (item.id === id ? ({ ...item, ...patch } as ItemIpc) : item));

/** Nothing catches a rejected rename here, so an unhandled one fails the run. */
function App() {
  shared.catalog = useCatalogTree();
  return (
    <SidebarProvider>
      <SidebarShell />
      <CatalogNotices />
    </SidebarProvider>
  );
}

const input = () => screen.getByLabelText<HTMLInputElement>("rename-input");
const shown = () => screen.getByLabelText("open-collection").textContent;
async function openRename(name: string) {
  await waitFor(() => expect(shown()).toBe(name));
  fireEvent.doubleClick(screen.getByLabelText("open-collection"));
}
const type = (value: string) => fireEvent.change(input(), { target: { value } });
/** Another writer commits, and the window shows it before the input is submitted. */
async function remote(patch: Partial<CollectionIpc>) {
  await act(async () => commit("c1", patch));
  await waitFor(() => expect(catalogEdits.tree()).toEqual(backend.roots));
}

beforeEach(() => {
  vi.clearAllMocks();
  catalogEdits.reset();
  backend.revision = 1;
  backend.blocked = null;
  backend.roots = [
    {
      id: "c1", name: "Agent 3", items: [], variables: [], auth: { kind: "none" }, default_tls: false,
      skip_tls_verify: false, pinned: false, description: null, created_at: 0, expanded: false,
    },
  ];
});

describe("inline collection rename", () => {
  it("keeps the name another writer committed while the input was open", async () => {
    render(<App />);
    await openRename("Agent 3");
    const field = input();
    type("Desktop typed");
    await remote({ name: "Agent" });
    expect(input()).toBe(field);
    expect(field.value).toBe("Desktop typed");
    expect(document.activeElement).toBe(field);

    fireEvent.keyDown(field, { key: "Enter" });
    expect(await screen.findByText(m.conflict(m.target(m.fields.name, "Agent")))).toBeInTheDocument();
    expect(ipc.collectionEdit).toHaveBeenCalledTimes(1);
    expect(ipc.collectionEdit).toHaveBeenCalledWith("c1", { field: "name", base: "Agent 3", next: "Desktop typed" });
    expect(backend).toMatchObject({ revision: 2, roots: [{ name: "Agent" }] });
    await waitFor(() => expect(shown()).toBe("Agent"));
    expect(toast.success).not.toHaveBeenCalled();
    expect(toast.error).not.toHaveBeenCalled();

    fireEvent.click(screen.getByText(m.reload));
    await waitFor(() => expect(screen.queryByTestId("catalog-notice")).toBeNull());
    // A rename opened after the reload starts from the name it shows.
    await openRename("Agent");
    type("Desktop");
    fireEvent.keyDown(input(), { key: "Enter" });
    await waitFor(() => expect(backend).toMatchObject({ revision: 3, roots: [{ name: "Desktop" }] }));
    expect(screen.queryByTestId("catalog-notice")).toBeNull();
  });

  it("leaves the new name alone when the open input was never changed", async () => {
    render(<App />);
    await openRename("Agent 3");
    await remote({ name: "Agent" });
    fireEvent.blur(input());
    await waitFor(() => expect(shown()).toBe("Agent"));
    expect(ipc.collectionEdit).not.toHaveBeenCalled();
  });

  it("saves the name after another writer changed a different field", async () => {
    render(<App />);
    await openRename("Agent 3");
    type("Desktop typed");
    await remote({ description: "from the agent" });
    fireEvent.keyDown(input(), { key: "Enter" });
    await waitFor(() =>
      expect(backend.roots[0]).toMatchObject({ name: "Desktop typed", description: "from the agent" }),
    );
    expect(toast.success).toHaveBeenCalledWith('Renamed to "Desktop typed"');
    expect(screen.queryByTestId("catalog-notice")).toBeNull();
  });

  it("advises a restart instead of a reload while a commit is pending", async () => {
    render(<App />);
    await openRename("Agent 3");
    type("Desktop typed");
    await remote({ name: "Agent" });
    backend.blocked = "RecoveryRequired";
    fireEvent.keyDown(input(), { key: "Enter" });
    expect(await screen.findByText(m.recovery)).toBeInTheDocument();
    expect(screen.getAllByTestId("catalog-notice")).toHaveLength(1);
    expect(screen.queryByText(m.reload)).toBeNull();
    expect(backend.roots[0].name).toBe("Agent");
  });
});

const child: ItemIpc = {
  type: "request", id: "r2", name: "Child", last_used_at: null, use_count: 0,
  template: {
    protocol: "grpc", address_template: "h", service: "s", method: "m", body_template: "{}", metadata: [],
    auth: { kind: "none" }, tls_override: null,
  },
};

describe.each([
  {
    kind: "folder", id: "f1", original: "Original folder", agent: "MCP folder", typed: "Desktop folder",
    unrelated: { items: [child] },
  },
  {
    kind: "request", id: "r1", original: "Inspect local response", agent: "MCP request", typed: "Desktop request",
    unrelated: { use_count: 5 },
  },
])("inline $kind rename", ({ id, original, agent, typed, unrelated }) => {
  const row = () => document.querySelector(`[data-node-id="${id}"]`);
  const open = async (name: string) => {
    await waitFor(() => expect(row()).toHaveTextContent(name));
    fireEvent.doubleClick(screen.getByText(name));
  };
  const remoteItem = (patch: object) => remote({ items: patchItem(id, patch) });

  beforeEach(() => {
    backend.roots[0].expanded = true;
    backend.roots[0].items = [
      { type: "folder", id: "f1", name: "Original folder", items: [], expanded: false },
      { ...child, id: "r1", name: "Inspect local response" },
    ];
  });

  it.each(["Enter", "blur"])("keeps the name another writer committed before %s", async (submit) => {
    render(<App />);
    await open(original);
    const field = input();
    type(typed);
    await remoteItem({ name: agent });
    expect(input()).toBe(field);
    expect(field.value).toBe(typed);

    if (submit === "Enter") fireEvent.keyDown(field, { key: "Enter" });
    else fireEvent.blur(field);
    expect(await screen.findByText(m.conflict(m.target(agent, "Agent 3")))).toBeInTheDocument();
    expect(ipc.collectionRenameItem).toHaveBeenCalledTimes(1);
    expect(ipc.collectionRenameItem).toHaveBeenCalledWith("c1", id, typed, original);
    expect(backend.revision).toBe(2);
    expect(itemOf(id)?.name).toBe(agent);
    await waitFor(() => expect(row()).toHaveTextContent(agent));
    expect(toast.success).not.toHaveBeenCalled();
    expect(toast.error).not.toHaveBeenCalled();

    fireEvent.click(screen.getByText(m.reload));
    await waitFor(() => expect(screen.queryByTestId("catalog-notice")).toBeNull());
    await open(agent);
    type(typed);
    fireEvent.keyDown(input(), { key: "Enter" });
    await waitFor(() => expect(itemOf(id)?.name).toBe(typed));
    expect(backend.revision).toBe(3);
    expect(screen.queryByTestId("catalog-notice")).toBeNull();
  });

  it("leaves the new name alone when the open input was never changed", async () => {
    render(<App />);
    await open(original);
    await remoteItem({ name: agent });
    fireEvent.blur(input());
    await waitFor(() => expect(row()).toHaveTextContent(agent));
    expect(ipc.collectionRenameItem).not.toHaveBeenCalled();
  });

  it("saves the name after another writer changed something else", async () => {
    render(<App />);
    await open(original);
    type(typed);
    await remoteItem(unrelated);
    fireEvent.blur(input());
    await waitFor(() => expect(itemOf(id)).toMatchObject({ name: typed, ...unrelated }));
    expect(toast.success).toHaveBeenCalledWith(`Renamed to "${typed}"`);
    expect(screen.queryByTestId("catalog-notice")).toBeNull();
  });

  it("advises a restart instead of a reload while a commit is pending", async () => {
    render(<App />);
    await open(original);
    type(typed);
    await remoteItem({ name: agent });
    backend.blocked = "RecoveryRequired";
    fireEvent.keyDown(input(), { key: "Enter" });
    expect(await screen.findByText(m.recovery)).toBeInTheDocument();
    expect(screen.getAllByTestId("catalog-notice")).toHaveLength(1);
    expect(screen.queryByText(m.reload)).toBeNull();
    expect(itemOf(id)?.name).toBe(agent);
  });
});
