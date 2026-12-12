import { describe, it, expect, vi, beforeEach, afterEach } from "vitest";
import { renderHook, act } from "@testing-library/react";

const autosaveDraft = vi.fn().mockResolvedValue(undefined);
vi.mock("./save", () => ({
  autosaveDraft: (...args: unknown[]) => autosaveDraft(...args),
}));

import { useAutosaveDraft } from "./useAutosaveDraft";
import { workflowStore } from "@/features/workflow/store";
import { newStep } from "@/features/workflow/model";
import { newHttpStep } from "@/features/http/model";

const updateItemContent = vi.fn().mockResolvedValue(undefined);
const step = () => newStep({ address: "h:443", tls: false, service: "p.S", method: "M" });

beforeEach(() => {
  vi.useFakeTimers();
  autosaveDraft.mockClear();
  updateItemContent.mockClear();
  workflowStore.reset();
});
afterEach(() => {
  vi.useRealTimers();
});

describe("useAutosaveDraft", () => {
  it("does not autosave an unbound draft", () => {
    renderHook(() => useAutosaveDraft(updateItemContent, 500));
    act(() => {
      workflowStore.setDraft(step()); // unbound
    });
    act(() => {
      workflowStore.updateGrpcDraft(workflowStore.getState().draft!.id, { requestJson: '{"a":1}' });
    });
    act(() => {
      vi.advanceTimersByTime(1000);
    });
    expect(autosaveDraft).not.toHaveBeenCalled();
  });

  it("does not autosave on the bind itself (no edit yet)", () => {
    renderHook(() => useAutosaveDraft(updateItemContent, 500));
    act(() => {
      workflowStore.setDraft(step(), { collectionId: "c1", requestId: "r1" });
    });
    act(() => {
      vi.advanceTimersByTime(1000);
    });
    expect(autosaveDraft).not.toHaveBeenCalled();
  });

  it("keeps a gRPC replay out of the saved template when only the run changes", () => {
    renderHook(() => useAutosaveDraft(updateItemContent, 500));
    const replay = { ...step(), requestJson: '{"literal":"{{name}}"}' };
    act(() => workflowStore.setDraft(replay, { collectionId: "c1", requestId: "r1" }));
    act(() => workflowStore.updateGrpcDraft(replay.id, { status: "sending", requestId: "run" }));
    act(() => workflowStore.updateGrpcDraft(replay.id, { status: "ok", requestId: null }));
    act(() => { vi.advanceTimersByTime(500); });
    expect(autosaveDraft).not.toHaveBeenCalled();
  });

  it("opening history for the same HTTP origin does not save the replay over the original", () => {
    renderHook(() => useAutosaveDraft(updateItemContent, 500));
    const origin = { collectionId: "c1", requestId: "h1" };
    const saved = newHttpStep();
    const replay = newHttpStep({ template: { ...saved.template, body: { kind: "text", text: "{{name}}" } } });
    act(() => workflowStore.setDraft(saved, origin));
    act(() => workflowStore.setDraft(replay, { ...origin }));
    act(() => { vi.advanceTimersByTime(500); });
    expect(autosaveDraft).not.toHaveBeenCalled();
    act(() => workflowStore.editHttpTemplate(replay.id, { url_template: "https://example.test/edited" }));
    act(() => { vi.advanceTimersByTime(500); });
    expect(autosaveDraft).toHaveBeenCalledTimes(1);
  });

  it("debounced-autosaves an origin-bound draft after a content edit", () => {
    renderHook(() => useAutosaveDraft(updateItemContent, 500));
    act(() => {
      workflowStore.setDraft(step(), { collectionId: "c1", requestId: "r1" });
    });
    act(() => {
      workflowStore.updateGrpcDraft(workflowStore.getState().draft!.id, { requestJson: '{"a":1}' });
    });
    expect(autosaveDraft).not.toHaveBeenCalled(); // still within debounce window
    act(() => {
      vi.advanceTimersByTime(500);
    });
    expect(autosaveDraft).toHaveBeenCalledTimes(1);
    expect(autosaveDraft).toHaveBeenCalledWith(
      updateItemContent,
      { collectionId: "c1", requestId: "r1" },
      expect.objectContaining({ requestJson: '{"a":1}' }),
    );
  });

  it("coalesces rapid edits into a single autosave", () => {
    renderHook(() => useAutosaveDraft(updateItemContent, 500));
    act(() => {
      workflowStore.setDraft(step(), { collectionId: "c1", requestId: "r1" });
    });
    act(() => {
      workflowStore.updateGrpcDraft(workflowStore.getState().draft!.id, { requestJson: '{"a":1}' });
    });
    act(() => {
      vi.advanceTimersByTime(300);
    });
    act(() => {
      workflowStore.updateGrpcDraft(workflowStore.getState().draft!.id, { requestJson: '{"a":2}' });
    });
    act(() => {
      vi.advanceTimersByTime(300);
    });
    expect(autosaveDraft).not.toHaveBeenCalled(); // timer reset by the 2nd edit
    act(() => {
      vi.advanceTimersByTime(200);
    });
    expect(autosaveDraft).toHaveBeenCalledTimes(1);
  });

  it("autosaves a bound HTTP draft after a template edit", () => {
    renderHook(() => useAutosaveDraft(updateItemContent, 500));
    const d = newHttpStep();
    act(() => {
      workflowStore.setDraft(d, { collectionId: "c1", requestId: "h1" });
    });
    act(() => {
      workflowStore.editHttpTemplate(d.id, { url_template: "{{base}}/users" });
    });
    act(() => {
      vi.advanceTimersByTime(500);
    });
    expect(autosaveDraft).toHaveBeenCalledTimes(1);
    expect(autosaveDraft).toHaveBeenCalledWith(
      updateItemContent,
      { collectionId: "c1", requestId: "h1" },
      expect.objectContaining({ protocol: "http", template: expect.objectContaining({ url_template: "{{base}}/users" }) }),
    );
  });

  it("never autosaves a bound HTTP draft for a run change alone", () => {
    renderHook(() => useAutosaveDraft(updateItemContent, 500));
    const d = newHttpStep();
    act(() => {
      workflowStore.setDraft(d, { collectionId: "c1", requestId: "h1" });
    });
    act(() => {
      workflowStore.setHttpRun(d.id, { status: "sending", requestId: "r" });
    });
    act(() => {
      workflowStore.setHttpRun(d.id, { status: "error", error: { kind: "refused", message: "x" } });
    });
    act(() => {
      vi.advanceTimersByTime(1000);
    });
    expect(autosaveDraft).not.toHaveBeenCalled();
  });
});
