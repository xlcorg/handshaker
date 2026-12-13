import { afterEach, expect, it, vi } from "vitest";
import type { CatalogChanged, CollectionIpc } from "@/ipc/bindings";
import { workflowStore } from "@/features/workflow/store";
import { newHttpStep } from "@/features/http/model";
import { notifyCollectionRestore, reconcileDraft, watchCatalog } from "./catalogSync";

const events = vi.hoisted(() => ({
  snapshot: vi.fn(),
  changed: vi.fn(),
  presence: vi.fn(),
}));
vi.mock("@/ipc/client", () => ({ ipc: { catalogSnapshot: events.snapshot } }));
vi.mock("@/ipc/events", () => ({
  onCatalogChanged: events.changed,
  onAgentPresenceChanged: events.presence,
}));

function root(id: string): CollectionIpc {
  return {
    id,
    name: id,
    items: [],
    variables: {},
    auth: { kind: "none" },
    default_tls: false,
    skip_tls_verify: false,
    pinned: false,
    description: null,
    created_at: 0,
    expanded: false,
  };
}

afterEach(() => {
  vi.clearAllMocks();
  workflowStore.reset();
});

it("buffers changes during the snapshot, applies a move together and repairs gaps and failed reads", async () => {
  const remove = vi.fn();
  let change!: (event: CatalogChanged) => void;
  let presence!: (event: { snapshot: { catalog_revision: number } }) => void;
  events.changed.mockImplementation(async (fn) => {
    change = fn;
    return remove;
  });
  events.presence.mockImplementation(async (fn) => {
    presence = fn;
    return remove;
  });
  const first = root("one"),
    second = root("two"),
    other = root("stable");
  events.snapshot
    .mockImplementationOnce(async () => {
      change({ revision: 1, changed_ids: ["two"], removed_ids: ["one"] });
      return { revision: 0, collections: [first, other] };
    })
    .mockResolvedValueOnce({ revision: 1, collections: [second] })
    .mockResolvedValueOnce({ revision: 3, collections: [other] })
    .mockRejectedValueOnce(new Error("offline"))
    .mockResolvedValueOnce({ revision: 4, collections: [first] });
  let tree: CollectionIpc[] = [];
  const apply = vi.fn((next) => {
    tree = next;
  });
  const stop = watchCatalog(
    () => tree,
    apply,
    async () => {},
  );
  try {
    await vi.waitFor(() => expect(tree).toEqual([other, second]));
    expect(events.snapshot).toHaveBeenNthCalledWith(2, ["two", "one"]);
    change({ revision: 1, changed_ids: ["two"], removed_ids: ["one"] });
    change({ revision: 3, changed_ids: [], removed_ids: ["two"] });
    await vi.waitFor(() => expect(tree).toEqual([other]));
    expect(events.snapshot).toHaveBeenNthCalledWith(3, null);
    change({ revision: 4, changed_ids: ["one"], removed_ids: [] });
    await vi.waitFor(() => expect(events.snapshot).toHaveBeenCalledTimes(4));
    presence({ snapshot: { catalog_revision: 4 } });
    await vi.waitFor(() => expect(tree).toEqual([first]));
    expect(events.snapshot).toHaveBeenLastCalledWith(null);
    expect(apply).toHaveBeenCalledTimes(4);
  } finally {
    stop();
  }
  expect(remove).toHaveBeenCalledTimes(2);
});

it("preserves text and detaches a moved or deleted draft without retargeting it", () => {
  const draft = newHttpStep();
  draft.template.url_template = "https://example.test/unsaved";
  const origin = { collectionId: "one", requestId: "req" };
  workflowStore.setDraft(draft, origin);
  const old = root("one");
  old.items.push({
    id: "req",
    type: "request",
    name: "One",
    last_used_at: null,
    use_count: 0,
    template: { protocol: "http", ...draft.template },
  });
  reconcileDraft([old], [{ ...old, name: "Other" }]);
  expect(workflowStore.getState().draftOrigin).toEqual(origin);
  reconcileDraft([old], [{ ...old, id: "two" }]);
  expect(workflowStore.getState()).toMatchObject({
    draftOrigin: null,
    draftDirty: true,
    draft: { collectionId: null, template: draft.template },
  });
});

it("reseeds settings only after an authoritative post-restore snapshot", async () => {
  let change!: (event: CatalogChanged) => void;
  events.changed.mockImplementation(async (fn) => {
    change = fn;
    return vi.fn();
  });
  events.presence.mockResolvedValue(vi.fn());
  const old = root("one");
  const restored = { ...old, variables: { host: "recovered" } };
  let release!: () => void;
  events.snapshot
    .mockResolvedValueOnce({ revision: 1, collections: [old] })
    .mockImplementationOnce(() => new Promise((resolve) => {
      release = () => resolve({ revision: 2, collections: [old] });
    }))
    .mockResolvedValueOnce({ revision: 3, collections: [restored] });
  let tree: CollectionIpc[] = [];
  const reseed = vi.fn((_ids: string[]) => tree[0].variables);
  const stop = watchCatalog(() => tree, (next) => { tree = next; }, async () => {}, reseed);
  try {
    await vi.waitFor(() => expect(tree).toEqual([old]));
    change({ revision: 2, changed_ids: ["one"], removed_ids: [] });
    await vi.waitFor(() => expect(release).toBeDefined());
    const refresh = notifyCollectionRestore(["one"]);
    change({ revision: 3, changed_ids: ["one"], removed_ids: [] });
    expect(reseed).not.toHaveBeenCalled();
    release();
    await refresh;
    expect(reseed).toHaveReturnedWith({ host: "recovered" });
    expect(reseed).toHaveBeenCalledTimes(1);
    expect(reseed).toHaveBeenCalledWith(["one"]);
    expect(events.snapshot).toHaveBeenCalledTimes(3);
  } finally {
    stop();
  }
});
