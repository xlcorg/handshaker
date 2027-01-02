import { afterEach, beforeEach, expect, it, vi } from "vitest";
import type { CollectionEditIpc, CollectionIpc } from "@/ipc/bindings";

const collectionEdit = vi.hoisted(() => vi.fn());
vi.mock("@/ipc/client", () => ({ ipc: { collectionEdit } }));

import { collection } from "@/features/history/testFixtures";
import { catalogEdits, deepEqual, type EditField } from "./catalogEdits";

interface Call {
  id: string;
  edit: CollectionEditIpc;
  explicitDelete: boolean;
  ok: () => void;
  fail: (error: unknown) => void;
}
let calls: Call[];
let tree: CollectionIpc[];
const refresh = vi.fn(async () => true);
const sent = () => calls.map(({ edit }) => [edit.base, edit.next]);
const tick = (ms = 0) => vi.advanceTimersByTimeAsync(ms);
const open = (
  field: EditField,
  original: CollectionEditIpc["next"],
  collectionId = "c1",
) => catalogEdits.open({ collectionId, field }, original);

beforeEach(() => {
  vi.useFakeTimers();
  calls = [];
  refresh.mockClear();
  collectionEdit
    .mockReset()
    .mockImplementation(
      (id: string, edit: CollectionEditIpc, explicitDelete: boolean) =>
        new Promise<void>((ok, fail) =>
          calls.push({ id, edit, explicitDelete, ok, fail }),
        ),
    );
  tree = [collection("c1", []), collection("c2", [])];
  catalogEdits.reset();
  catalogEdits.connect({
    tree: () => tree,
    apply: (next) => (tree = next),
    refresh,
  });
});
afterEach(() => vi.useRealTimers());

it("runs one save at a time and keeps only the latest waiting text", async () => {
  open("description", "x");
  open("description", "x", "c2");
  catalogEdits.edit("c1/description", "xy", { now: true });
  catalogEdits.edit("c2/description", "other", { now: true });
  await tick();
  catalogEdits.edit("c1/description", "xyz");
  catalogEdits.edit("c1/description", "xyzw");
  await tick(500);
  expect(sent()).toEqual([["x", "xy"]]);
  calls[0].ok();
  await tick();
  expect(sent()).toEqual([
    ["x", "xy"],
    ["x", "other"],
  ]);
  calls[1].ok();
  await tick();
  expect(sent()[2]).toEqual(["xy", "xyzw"]);
});

it("keeps edits around an explicit delete apart and in order", async () => {
  const a: [string, string][] = [
    ["a", "1"],
    ["b", "2"],
  ];
  open("variables", a);
  catalogEdits.edit("c1/variables", [
    ["a", "1!"],
    ["b", "2"],
  ]);
  catalogEdits.edit("c1/variables", [["a", "1!"]], { explicitDelete: true });
  catalogEdits.edit("c1/variables", [["a", "1!!"]]);
  for (let i = 0; i < 3; i++) {
    await tick(500);
    calls[i].ok();
  }
  await tick();
  expect(
    calls.map((c) => [c.edit.base, c.edit.next, c.explicitDelete]),
  ).toEqual([
    [
      a,
      [
        ["a", "1!"],
        ["b", "2"],
      ],
      false,
    ],
    [
      [
        ["a", "1!"],
        ["b", "2"],
      ],
      [["a", "1!"]],
      true,
    ],
    [[["a", "1!"]], [["a", "1!!"]], false],
  ]);
});

it("shares repeated flushes, which cover the replacement", async () => {
  open("description", "x");
  catalogEdits.edit("c1/description", "xy");
  const first = catalogEdits.flush();
  await tick();
  catalogEdits.edit("c1/description", "xyz");
  const done = vi.fn();
  void Promise.all([first, catalogEdits.flush(), catalogEdits.flush()]).then(
    done,
  );
  calls[0].ok();
  await tick();
  expect(calls).toHaveLength(2);
  expect(done).not.toHaveBeenCalled();
  calls[1].ok();
  await tick();
  expect(done).toHaveBeenCalledWith([true, true, true]);
  expect(tree[0].description).toBe("xyz");
});

it("does not report success while some input is incomplete", async () => {
  open("variables", []);
  catalogEdits.edit("c1/variables", [["a", "1"]], { incomplete: true });
  const flushed = catalogEdits.flush();
  await tick();
  calls[0].ok();
  expect(await flushed).toBe(false);
  expect(catalogEdits.status("c1/variables")).toBe("incomplete");
});

it("unreadable MCP settings fail the save without calling it stale", async () => {
  open("description", "x");
  catalogEdits.edit("c1/description", "xy", { now: true });
  await tick();
  calls[0].fail({ type: "ConfigCorrupt", message: "unreadable" });
  await tick();
  expect(catalogEdits.status("c1/description")).toBe("failed");
  expect(catalogEdits.notices().map((n) => n.text)).toEqual([
    expect.stringContaining("Check mcp_config.json"),
  ]);
});

it("a failed target leaves the next one running and does not resume by typing", async () => {
  open("description", "x");
  open("description", "x", "c2");
  catalogEdits.edit("c1/description", "xy", { now: true });
  catalogEdits.edit("c2/description", "other", { now: true });
  await tick();
  calls[0].fail({ type: "CatalogConflict", message: "changed" });
  await tick();
  expect(calls[1].id).toBe("c2");
  calls[1].ok();
  catalogEdits.dismiss("c1/description");
  catalogEdits.edit("c1/description", "xyz", { now: true });
  expect(await catalogEdits.flush()).toBe(false);
  await tick(60_000);
  expect(calls).toHaveLength(2);
  expect(catalogEdits.status("c1/description")).toBe("conflict");
  expect(refresh).toHaveBeenCalledTimes(1);

  tree = [{ ...tree[0], description: "theirs" }, tree[1]];
  await catalogEdits.reload(["c1/description"]);
  expect(catalogEdits.session("c1/description")).toMatchObject({
    original: "theirs",
    latest: "theirs",
    seed: 1,
  });
  catalogEdits.edit("c1/description", "again", { now: true });
  await tick();
  expect(sent()[2]).toEqual(["theirs", "again"]);
});

it("keeps a stopped editor stopped when the reload fails", async () => {
  open("description", "x");
  catalogEdits.edit("c1/description", "xy", { now: true });
  await tick();
  calls[0].fail({ type: "Persistence", message: "disk" });
  await tick();
  refresh.mockResolvedValueOnce(false);
  expect(await catalogEdits.reload(["c1/description"])).toBe(false);
  expect(catalogEdits.session("c1/description")).toMatchObject({
    stopped: "failed",
    latest: "xy",
  });
  expect(catalogEdits.notices()).toHaveLength(1);
});

it("never takes another writer's equal value as the original of a pending edit", async () => {
  open("description", "x");
  catalogEdits.edit("c1/description", "xy");
  catalogEdits.replaceTree([{ ...tree[0], description: "xy" }, tree[1]]);
  await tick(5000);
  expect(calls).toEqual([]);
  expect(catalogEdits.status("c1/description")).toBe("conflict");
});

it("compares lists in order and objects by content", () => {
  const rows = [
    ["2", "a"],
    ["host", "b"],
  ];
  expect(deepEqual(rows, [...rows])).toBe(true);
  expect(deepEqual(rows, [...rows].reverse())).toBe(false);
  const tls = { default_tls: true, skip_tls_verify: false };
  expect(deepEqual(tls, { skip_tls_verify: false, default_tls: true })).toBe(
    true,
  );
  expect(deepEqual({ kind: "none" }, { kind: "off" })).toBe(false);
});

it("rejects confirmed input whose base another writer has replaced", async () => {
  open("description", "x");
  const confirm = (next: string, base: string) =>
    catalogEdits.edit("c1/description", next, { now: true, base });
  catalogEdits.replaceTree([{ ...tree[0], description: "external" }, tree[1]]);
  confirm("mine", "x");
  await tick();
  expect(calls).toEqual([]);
  expect(catalogEdits.status("c1/description")).toBe("conflict");

  await catalogEdits.reload(["c1/description"]);
  confirm("mine", "external");
  await tick();
  expect(sent()).toEqual([["external", "mine"]]);
  // Input opened over a save that is still running starts from its text.
  confirm("newer", "mine");
  calls[0].ok();
  await tick();
  expect(sent()[1]).toEqual(["mine", "newer"]);
});
