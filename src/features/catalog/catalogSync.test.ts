import { beforeEach, expect, it, vi } from "vitest";
import type { CatalogChanged, CollectionIpc } from "@/ipc/bindings";
import { catalogEdits } from "./catalogEdits";
import { watchCatalog } from "./catalogSync";

const events = vi.hoisted(() => ({
  snapshot: vi.fn(),
  changed: vi.fn(),
  presence: vi.fn(),
}));
vi.mock("@/ipc/client", () => ({
  agentPresenceGet: async () => ({ catalog_revision: 0 }),
  ipc: { catalogSnapshot: events.snapshot },
}));
vi.mock("@/ipc/events", () => ({
  onCatalogChanged: events.changed,
  onAgentPresenceChanged: events.presence,
}));

function root(id: string): CollectionIpc {
  return {
    id,
    name: id,
    items: [],
    variables: [],
    auth: { kind: "none" },
    default_tls: false,
    skip_tls_verify: false,
    pinned: false,
    description: null,
    created_at: 0,
    expanded: false,
  };
}

let tree: CollectionIpc[] = [];
const apply = vi.fn((next: CollectionIpc[]) => {
  tree = next;
});
function connect() {
  const watch = watchCatalog(() => tree, () => root("starter"));
  catalogEdits.connect({ tree: () => tree, apply, refresh: watch.refresh });
  return watch;
}

beforeEach(() => {
  tree = [];
  vi.resetAllMocks();
  apply.mockImplementation((next) => {
    tree = next;
  });
  catalogEdits.reset();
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
  const { stop } = connect();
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

it("applies an import over an older reload, whichever of them was requested first", async () => {
  let change!: (event: CatalogChanged) => void;
  events.changed.mockImplementation(async (fn) => {
    change = fn;
    return vi.fn();
  });
  events.presence.mockResolvedValue(vi.fn());
  const old = root("one");
  const imported = { ...old, variables: [["host", "imported"] as [string, string]] };
  let release!: () => void;
  events.snapshot
    .mockResolvedValueOnce({ revision: 1, collections: [old] })
    .mockImplementationOnce(() => new Promise((resolve) => {
      release = () => resolve({ revision: 1, collections: [old] });
    }))
    .mockResolvedValueOnce({ revision: 2, collections: [imported] })
    // A reader that started earlier can still answer last.
    .mockResolvedValueOnce({ revision: 1, collections: [old] });
  const watch = connect();
  try {
    await watch.ready;
    const reload = watch.refresh();
    await vi.waitFor(() => expect(release).toBeDefined());
    change({ revision: 2, changed_ids: ["one"], removed_ids: [] });
    release();
    await reload;
    await vi.waitFor(() => expect(tree).toEqual([imported]));
    await watch.refresh();
    expect(events.snapshot).toHaveBeenCalledTimes(4);
    expect(tree).toEqual([imported]);
  } finally {
    watch.stop();
  }
});

it("publishes a new tree for a change of history alone and keeps unsaved input", async () => {
  let change!: (event: CatalogChanged) => void;
  events.changed.mockImplementation(async (fn) => {
    change = fn;
    return vi.fn();
  });
  events.presence.mockResolvedValue(vi.fn());
  events.snapshot
    .mockResolvedValueOnce({ revision: 1, collections: [root("one")] })
    .mockResolvedValue({ revision: 2, collections: [] });
  const watch = connect();
  try {
    await watch.ready;
    const before = tree;
    const target = { collectionId: "one", field: "description" } as const;
    catalogEdits.open(target, null);
    catalogEdits.edit("one/description", "typed");
    change({ revision: 2, changed_ids: [], removed_ids: [] });
    await vi.waitFor(() => expect(tree).not.toBe(before));
    expect(events.snapshot).toHaveBeenLastCalledWith([]);
    expect(tree).toEqual(before);
    expect(catalogEdits.status("one/description")).toBe("saving");
    expect(catalogEdits.current(target)).toBe("typed");
  } finally {
    watch.stop();
    catalogEdits.reset();
  }
});

it("reports a failed or unanswered refresh once and keeps the queue going", async () => {
  vi.useFakeTimers();
  events.changed.mockResolvedValue(vi.fn());
  events.presence.mockResolvedValue(vi.fn());
  events.snapshot.mockImplementation(() => new Promise(() => {}));
  const watch = connect();
  try {
    await vi.advanceTimersByTimeAsync(30_000);
    expect(await watch.ready).toBe(false);
    expect(catalogEdits.notices()).toEqual([expect.objectContaining({ key: "refresh", reload: true })]);
    catalogEdits.dismiss("refresh");
    for (let i = 0; i < 10; i++) window.dispatchEvent(new Event("focus"));
    // A save behind the unanswered reads still gets its turn.
    const save = vi.fn(async () => {});
    void catalogEdits.exclusive(save);
    await vi.advanceTimersByTimeAsync(60_000);
    expect(save).toHaveBeenCalled();
    expect(catalogEdits.notices()).toEqual([]);
    events.snapshot.mockResolvedValue({ revision: 1, collections: [root("one")] });
    const refreshed = watch.refresh();
    await vi.advanceTimersByTimeAsync(60_000);
    expect(await refreshed).toBe(true);
    expect(tree).toEqual([root("one")]);
  } finally {
    watch.stop();
    vi.useRealTimers();
  }
});
