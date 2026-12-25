import { describe, it, expect, vi, beforeEach } from "vitest";

vi.mock("@tauri-apps/plugin-dialog", () => ({ save: vi.fn(), open: vi.fn() }));
vi.mock("sonner", () => ({ toast: { success: vi.fn(), error: vi.fn() } }));
vi.mock("@/features/envs/envRevision", () => ({ bumpEnvRevision: vi.fn() }));
vi.mock("@/ipc/client", () => ({
  ipc: { bundleExport: vi.fn(), bundleImportInspect: vi.fn(), bundleImportApply: vi.fn() },
}));

import { save, open } from "@tauri-apps/plugin-dialog";
import { toast } from "sonner";
import { bumpEnvRevision } from "@/features/envs/envRevision";
import { ipc } from "@/ipc/client";
import { messages } from "@/lib/messages";
import { exportBundle, pickAndInspectImport, applyImport } from "./transfer";

beforeEach(() => vi.clearAllMocks());

describe("exportBundle", () => {
  it("writes to the chosen path", async () => {
    (save as ReturnType<typeof vi.fn>).mockResolvedValue("/tmp/x.json");
    await exportBundle("col-1", "x.json");
    expect(save).toHaveBeenCalledWith(
      expect.objectContaining({
        filters: [{ name: "Handshaker export", extensions: ["json"] }],
      }),
    );
    expect(ipc.bundleExport).toHaveBeenCalledWith("/tmp/x.json", "col-1");
    expect(toast.success).toHaveBeenCalled();
  });

  it("is a no-op when the save dialog is cancelled", async () => {
    (save as ReturnType<typeof vi.fn>).mockResolvedValue(null);
    await exportBundle(null, "all.json");
    expect(ipc.bundleExport).not.toHaveBeenCalled();
  });
});

describe("pickAndInspectImport", () => {
  it("normalizes a single path while keeping native imports available", async () => {
    vi.mocked(open).mockResolvedValue("/tmp/in.json");
    const summary = {
      collections_total: 1,
      collections_existing: 0,
      environments_total: 0,
      environments_existing: 0,
      fingerprint: "native-preview",
      postman: [],
    };
    vi.mocked(ipc.bundleImportInspect).mockResolvedValue(summary);
    const res = await pickAndInspectImport();
    expect(res).toEqual({ paths: ["/tmp/in.json"], summary });
    expect(ipc.bundleImportInspect).toHaveBeenCalledWith(["/tmp/in.json"]);
  });

  it("inspects multiple Postman files together and reports errors without applying", async () => {
    const files = ["/tmp/settings.json", "/tmp/export.zip"];
    (open as ReturnType<typeof vi.fn>).mockResolvedValue(files);
    vi.mocked(ipc.bundleImportInspect).mockRejectedValueOnce({ message: "Invalid data" });
    expect(await pickAndInspectImport()).toBeNull();
    expect(open).toHaveBeenCalledWith({
      directory: false,
      multiple: true,
      filters: [{ name: expect.stringMatching(/postman/i), extensions: ["json", "zip"] }],
    });
    expect(ipc.bundleImportInspect).toHaveBeenCalledWith(files);
    expect(ipc.bundleImportApply).not.toHaveBeenCalled();
    expect(toast.error).toHaveBeenCalledWith("Invalid data");
  });

  it("reports an ambiguous environment match before applying the backup", async () => {
    vi.mocked(open).mockResolvedValue("/tmp/in.json");
    vi.mocked(ipc.bundleImportInspect).mockRejectedValueOnce({ type: "EnvironmentImportConflict" });
    expect(await pickAndInspectImport()).toBeNull();
    expect(toast.error).toHaveBeenCalledWith(messages.catalog.transfer.environmentConflict);
    expect(ipc.bundleImportApply).not.toHaveBeenCalled();
    expect(toast.success).not.toHaveBeenCalled();
  });

  it("returns null when cancelled", async () => {
    (open as ReturnType<typeof vi.fn>).mockResolvedValue(null);
    expect(await pickAndInspectImport()).toBeNull();
    expect(ipc.bundleImportInspect).not.toHaveBeenCalled();
  });
});

describe("applyImport", () => {
  it("applies, bumps env revision, toasts", async () => {
    const result = {
      collections_added: 1,
      collections_updated: 0,
      environments_added: 0,
      environments_updated: 0,
    };
    (ipc.bundleImportApply as ReturnType<typeof vi.fn>).mockResolvedValue(result);
    const out = await applyImport(["/tmp/in.json"], "preview");
    expect(out).toEqual(result);
    expect(ipc.bundleImportApply).toHaveBeenCalledWith(["/tmp/in.json"], "preview");
    expect(bumpEnvRevision).toHaveBeenCalled();
    expect(toast.success).toHaveBeenCalled();
  });

  it("does not refresh or report success for a changed file", async () => {
    vi.mocked(ipc.bundleImportApply).mockRejectedValueOnce({ type: "ImportChanged" });
    expect(await applyImport(["/tmp/in.json"], "stale")).toBeNull();
    expect(bumpEnvRevision).not.toHaveBeenCalled();
    expect(toast.success).not.toHaveBeenCalled();
    expect(toast.error).toHaveBeenCalledWith(messages.catalog.transfer.importChanged);
  });
});
