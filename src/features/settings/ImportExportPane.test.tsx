import { describe, it, expect, vi } from "vitest";
import { act, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { open } from "@tauri-apps/plugin-dialog";
import { ipc } from "@/ipc/client";

vi.mock("@tauri-apps/plugin-dialog", () => ({
  save: vi.fn().mockResolvedValue(null),
  open: vi.fn().mockResolvedValue(null),
}));
vi.mock("@/ipc/client", () => ({
  ipc: {
    bundleExport: vi.fn(),
    bundleImportInspect: vi.fn(),
    bundleImportApply: vi.fn(),
    // CatalogProvider mounts useCatalogTree → reload() on mount.
    collectionList: vi.fn().mockResolvedValue([]),
    catalogInitialize: vi.fn().mockResolvedValue([]),
    collectionUpsert: vi.fn().mockResolvedValue(undefined),
    collectionGet: vi.fn().mockResolvedValue(undefined),
  },
}));

import { CatalogProvider } from "@/features/catalog/CatalogProvider";
import { ImportExportPane } from "./ImportExportPane";

describe("ImportExportPane", () => {
  it("offers exactly Export and Import with one picker for Postman JSON and ZIP files", async () => {
    render(
      <CatalogProvider>
        <ImportExportPane />
      </CatalogProvider>,
    );
    // CatalogProvider's mount effect awaits ipc.collectionList() and then sets tree +
    // loading; let those land inside the test rather than after teardown, outside act().
    expect(await screen.findByRole("button", { name: /^export$/i })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: /^import$/i })).toBeInTheDocument();
    expect(screen.getByText(/nothing is deleted/i)).toBeInTheDocument();
    expect(screen.getAllByRole("button")).toHaveLength(2);
    expect(screen.getByText(/postman json and zip files together/i)).toBeVisible();
  });

  it("imports a JSON and ZIP selection together only after preview and confirmation", async () => {
    const user = userEvent.setup();
    const files = ["/tmp/Staging.postman_environment.json", "/tmp/export.zip"];
    vi.mocked(open<{ multiple: true }>).mockResolvedValue(files);
    vi.mocked(ipc.bundleImportInspect).mockResolvedValue({
      collections_total: 1,
      collections_existing: 0,
      environments_total: 1,
      environments_existing: 0,
      fingerprint: "batch-preview",
      postman: [
        {
          kind: "collection",
          existing: false,
          skipped_everything: false,
          name: "Accounts",
          requests: 1,
          grpc_requests: 1,
          review_requests: 0,
          variables: 0,
          skipped_variables: 0,
          skipped_method: 0,
          skipped_body: 0,
          skipped_auth: 0,
          skipped_invalid: 0,
          has_scripts: false,
        },
        {
          kind: "environment",
          existing: false,
          skipped_everything: false,
          name: "Staging",
          requests: 0,
          grpc_requests: 0,
          review_requests: 0,
          variables: 2,
          skipped_variables: 0,
          skipped_method: 0,
          skipped_body: 0,
          skipped_auth: 0,
          skipped_invalid: 0,
          has_scripts: false,
        },
      ],
    });
    let finish!: () => void;
    const writing = new Promise<void>((resolve) => {
      finish = resolve;
    });
    vi.mocked(ipc.bundleImportApply).mockImplementationOnce(async () => {
      await writing;
      return {
        collections_added: 1,
        collections_updated: 0,
        environments_added: 1,
        environments_updated: 0,
      };
    });
    render(
      <CatalogProvider>
        <ImportExportPane />
      </CatalogProvider>,
    );
    const importButton = await screen.findByRole("button", { name: /^import$/i });
    await user.click(importButton);
    expect(open).toHaveBeenCalledWith({
      directory: false,
      multiple: true,
      filters: [{ name: expect.stringMatching(/postman/i), extensions: ["json", "zip"] }],
    });
    expect(ipc.bundleImportInspect).toHaveBeenCalledWith(files);
    expect(await screen.findByText("Accounts")).toBeVisible();
    expect(screen.getByText("Staging")).toBeVisible();
    await user.click(screen.getByRole("button", { name: /cancel/i }));
    expect(ipc.bundleImportApply).not.toHaveBeenCalled();

    await user.click(importButton);
    const dialog = await screen.findByRole("alertdialog");
    await user.click(within(dialog).getByRole("button", { name: /^import$/i }));
    expect(ipc.bundleImportApply).toHaveBeenCalledWith(files, "batch-preview");
    expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument();
    expect(importButton).toBeDisabled();
    await user.click(importButton);
    expect(open).toHaveBeenCalledTimes(2);
    await act(async () => finish());
    expect(importButton).toBeEnabled();
  });
});
