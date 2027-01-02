import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { CollectionIpc } from "@/ipc/bindings";

const collectionEdit = vi.hoisted(() => vi.fn());
vi.mock("@/ipc/client", () => ({ ipc: { collectionEdit } }));

import {
  collection,
  savedHttpRequest,
  savedRequest,
} from "@/features/history/testFixtures";
import { newHttpStep } from "@/features/http/model";
import { newStep } from "@/features/workflow/model";
import { workflowStore } from "@/features/workflow/store";
import { openSavedRequest } from "./actions";
import { catalogEdits } from "./catalogEdits";
import {
  bindCreatedDraft,
  draftNeedsSave,
  installDraftAutosave,
} from "./draftAutosave";
import { draftFromTemplate } from "./mapping";

let tree: CollectionIpc[];
let uninstall: () => void;
const grpc = savedRequest("g1");
const http = savedHttpRequest("h1");
const origin = (requestId: string) => ({ collectionId: "c1", requestId });
const draftId = () => workflowStore.getState().draft!.id;
const sent = () => collectionEdit.mock.calls.map(([, edit]) => edit);

beforeEach(() => {
  vi.useFakeTimers();
  collectionEdit.mockReset().mockResolvedValue(undefined);
  workflowStore.reset();
  catalogEdits.reset();
  tree = [collection("c1", [grpc, http])];
  catalogEdits.connect({
    tree: () => tree,
    apply: (next) => (tree = next),
    refresh: async () => true,
  });
  uninstall = installDraftAutosave();
});
afterEach(() => {
  uninstall();
  vi.useRealTimers();
});

describe("draft autosave", () => {
  it("never saves an unbound draft", async () => {
    workflowStore.setDraft(
      newStep({ address: "h:443", service: "p.S", method: "M" }),
    );
    workflowStore.updateGrpcDraft(draftId(), { requestJson: '{"a":1}' });
    void catalogEdits.flush();
    await vi.advanceTimersByTimeAsync(5000);
    expect(sent()).toEqual([]);
  });

  it("does not save on the bind itself or for a run change", async () => {
    openSavedRequest("c1", grpc);
    workflowStore.updateGrpcDraft(draftId(), {
      status: "sending",
      requestId: "run",
    });
    openSavedRequest("c1", http);
    workflowStore.setHttpRun(draftId(), {
      status: "sending",
      requestId: "run",
    });
    await vi.advanceTimersByTimeAsync(5000);
    expect(sent()).toEqual([]);
  });

  it("combines rapid edits into one save against the saved template", async () => {
    openSavedRequest("c1", grpc);
    workflowStore.updateGrpcDraft(draftId(), { requestJson: '{"a":1}' });
    await vi.advanceTimersByTimeAsync(300);
    workflowStore.updateGrpcDraft(draftId(), { requestJson: '{"a":2}' });
    await vi.advanceTimersByTimeAsync(499);
    expect(sent()).toEqual([]);
    await vi.advanceTimersByTimeAsync(1);
    expect(sent()).toEqual([
      {
        field: "request",
        item_id: "g1",
        base: grpc.template,
        next: { ...grpc.template, body_template: '{"a":2}' },
      },
    ]);
  });

  it("sends nothing when the text returns to the saved value", async () => {
    openSavedRequest("c1", http);
    const url = workflowStore.getState().draft!;
    workflowStore.editHttpTemplate(url.id, { url_template: "typo" });
    workflowStore.editHttpTemplate(url.id, {
      url_template: (http.template as { url_template: string }).url_template,
    });
    await vi.advanceTimersByTimeAsync(5000);
    expect(sent()).toEqual([]);
    expect(catalogEdits.status("c1/request/h1")).toBe("saved");
  });

  it.each([
    ["differs from the saved request", { method: "PUT" as const }, undefined],
    ["holds a literal body", {}, { body: true, query: false }],
  ])(
    "keeps a History draft detached when it %s",
    async (_, patch, literals) => {
      const draft = draftFromTemplate(http.template, "c1");
      if (draft.protocol !== "http") throw new Error("http");
      workflowStore.setDraft(
        newHttpStep({
          template: { ...draft.template, ...patch },
          collectionId: "c1",
        }),
        null,
      );
      const replay = {
        ...workflowStore.getState().draft!,
        ...(literals && { literals }),
      };
      workflowStore.setDraft({ ...replay, id: "replay" }, origin("h1"));
      expect(draftNeedsSave()).toBe(false);
      workflowStore.editHttpTemplate("replay", { url_template: "edited" });
      expect(draftNeedsSave()).toBe(true);
      void catalogEdits.flush();
      await vi.advanceTimersByTimeAsync(5000);
      expect(sent()).toEqual([]);
    },
  );

  it("keeps a draft detached when its request is unknown", async () => {
    workflowStore.setDraft(newHttpStep(), origin("missing"));
    workflowStore.editHttpTemplate(draftId(), { url_template: "edited" });
    await vi.advanceTimersByTimeAsync(5000);
    expect(sent()).toEqual([]);
  });

  it("saves text typed while the draft itself was being saved as a new request", async () => {
    const draft = draftFromTemplate(http.template, null);
    workflowStore.setDraft(draft);
    workflowStore.editHttpTemplate(draft.id, {
      url_template: "typed meanwhile",
    });
    bindCreatedDraft(origin("h1"), http.template);
    await vi.advanceTimersByTimeAsync(500);
    expect(sent()).toEqual([expect.objectContaining({ base: http.template })]);
  });

  it("follows a moved or removed request without retargeting the draft", () => {
    openSavedRequest("c1", http);
    const { draft } = workflowStore.getState();
    catalogEdits.replaceTree([{ ...tree[0], name: "Renamed" }]);
    expect(workflowStore.getState().draftOrigin).toMatchObject(origin("h1"));
    catalogEdits.replaceTree([{ ...tree[0], id: "c2" }]);
    expect(workflowStore.getState()).toMatchObject({
      draftOrigin: null,
      draftDirty: true,
      draft: { id: draft!.id, collectionId: null },
    });
  });

  it("opens the tree's version when the caller holds an older copy", () => {
    const stale = {
      ...http,
      template: { ...http.template, url_template: "stale" },
    } as typeof http;
    openSavedRequest("c1", stale);
    workflowStore.editHttpTemplate(draftId(), { method: "PATCH" });
    expect(catalogEdits.session("c1/request/h1")!.latest).toEqual({
      ...http.template,
      method: "PATCH",
    });
  });
});
