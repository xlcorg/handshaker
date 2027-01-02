import { describe, it, expect, vi, beforeEach } from "vitest";

vi.mock("@/ipc/client", () => ({
  ipc: {
    appSettingsGet: vi.fn(),
    appSettingsSet: vi.fn(),
  },
}));

import { ipc } from "@/ipc/client";
import { loadUiState, readUiState, patchUiState, resetUiState } from "./uiState";

beforeEach(() => {
  vi.clearAllMocks();
  resetUiState();
});

describe("uiState cache", () => {
  it("loadUiState reads from the backend and caches it", async () => {
    const value = { sort_key: "recent", active_request: null };
    vi.mocked(ipc.appSettingsGet).mockResolvedValue(value as never);
    await expect(loadUiState()).resolves.toBe(value);
    expect(ipc.appSettingsGet).toHaveBeenCalledTimes(1);
    expect(readUiState()).toBe(value);
  });

  it("patchUiState sends the FULL merged object and updates the cache", async () => {
    vi.mocked(ipc.appSettingsSet).mockResolvedValue(undefined as never);
    await patchUiState({ sort_key: "recent" });
    expect(ipc.appSettingsSet).toHaveBeenCalledWith({
      sort_key: "recent",
      active_request: null,
      links_placement: "strip",
    });
    expect(readUiState()).toEqual({
      sort_key: "recent",
      active_request: null,
      links_placement: "strip",
    });
  });

  it("subsequent patches do not clobber earlier fields", async () => {
    vi.mocked(ipc.appSettingsSet).mockResolvedValue(undefined as never);
    await patchUiState({ sort_key: "recent" });
    await patchUiState({ active_request: { collection_id: "c1", item_id: "r1" } });
    expect(ipc.appSettingsSet).toHaveBeenLastCalledWith({
      sort_key: "recent",
      active_request: { collection_id: "c1", item_id: "r1" },
      links_placement: "strip",
    });
    expect(readUiState()).toEqual({
      sort_key: "recent",
      active_request: { collection_id: "c1", item_id: "r1" },
      links_placement: "strip",
    });
  });

  it("writes one change at a time, and a failed write does not block the next", async () => {
    const replies: Array<(ok: boolean) => void> = [];
    vi.mocked(ipc.appSettingsSet).mockImplementation(
      () => new Promise((resolve, reject) => replies.push((ok) => (ok ? resolve() : reject(new Error("disk"))))),
    );
    const first = patchUiState({ sort_key: "recent" });
    const second = patchUiState({ active_request: { collection_id: "c1", item_id: "r1" } });
    await vi.waitFor(() => expect(replies).toHaveLength(1));
    replies[0](false);
    await expect(first).rejects.toThrow("disk");
    await vi.waitFor(() => expect(replies).toHaveLength(2));
    replies[1](true);
    await second;
    expect(ipc.appSettingsSet).toHaveBeenLastCalledWith(
      expect.objectContaining({ sort_key: "recent", active_request: { collection_id: "c1", item_id: "r1" } }),
    );
  });

  it("a load that answers after a change keeps the change", async () => {
    let answer!: (value: never) => void;
    vi.mocked(ipc.appSettingsGet).mockReturnValue(new Promise((resolve) => (answer = resolve)));
    vi.mocked(ipc.appSettingsSet).mockResolvedValue(undefined as never);
    const load = loadUiState();
    const patch = patchUiState({ active_request: { collection_id: "c1", item_id: "new" } });
    await vi.waitFor(() => expect(ipc.appSettingsGet).toHaveBeenCalled());
    answer({ sort_key: "recent", active_request: { collection_id: "c1", item_id: "old" } } as never);
    await Promise.all([load, patch]);
    const merged = { sort_key: "recent", active_request: { collection_id: "c1", item_id: "new" } };
    expect(readUiState()).toEqual(merged);
    expect(ipc.appSettingsSet).toHaveBeenCalledWith(merged);
  });
});
