import { beforeEach, describe, expect, it, vi } from "vitest";
import { act, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import type {
  CollectionIpc,
  CollectionVersionIpc,
  RestorePreviewIpc,
} from "@/ipc/bindings";
import { collectionHistory } from "@/ipc/collectionHistory";
import { notifyCollectionRestore } from "./catalogSync";
import { CollectionHistoryDialog } from "./CollectionHistoryDialog";

vi.mock("@/ipc/collectionHistory", () => ({
  collectionHistory: {
    list: vi.fn(),
    preview: vi.fn(),
    restore: vi.fn(),
    clear: vi.fn(),
    save: vi.fn(),
  },
}));
vi.mock("./catalogSync", () => ({ notifyCollectionRestore: vi.fn() }));
vi.mock("sonner", () => ({ toast: { success: vi.fn() } }));

const api = vi.mocked(collectionHistory);
const root: CollectionIpc = {
  id: "c",
  name: "Accounts",
  items: [
    { type: "folder", id: "f", name: "Today", items: [], expanded: false },
  ],
  variables: {},
  auth: { kind: "none" },
  default_tls: false,
  skip_tls_verify: false,
  pinned: false,
  description: null,
  created_at: 0,
  expanded: false,
};
const target = { id: root.id, name: root.name, missing: false };
const folder = {
  id: "refunds",
  collection_id: root.id,
  parent_id: "f",
  name: "Refunds",
  folder: true,
  position: 0,
};
const version: CollectionVersionIpc = {
  id: "v",
  created_at_ms: 100,
  kind: "automatic",
  reason: "delete_entries",
  actor: "user",
  label: null,
  counts: { removed: 3 },
  targets: [target],
  bytes: 42,
  deleted: [folder],
};
const preview: RestorePreviewIpc = {
  token: "verified",
  counts: { added: 3 },
  changes: [{ name: "Refunds", kind: "added" }],
  targets: [target],
  unchanged: false,
  missing_variables: [],
  protected_changes: false,
};
const setup = (deleted = false) => {
  const close = vi.fn();
  const user = userEvent.setup({ pointerEventsCheck: 0 });
  render(
    <CollectionHistoryDialog
      collectionId={deleted ? null : "c"}
      collections={deleted ? [] : [root]}
      onClose={close}
    />,
  );
  return { close, user };
};

beforeEach(() => {
  vi.resetAllMocks();
  api.list.mockResolvedValue([version]);
  api.preview.mockResolvedValue(preview);
  api.save.mockResolvedValue("v2");
  api.restore.mockResolvedValue(null);
  api.clear.mockResolvedValue(null);
});

describe("Collection version history", () => {
  it("keeps the agent copy and older backups separate, and saves an optional manual label", async () => {
    const manual = {
      ...version,
      deleted: [],
      kind: "manual",
      label: "Before migration",
      id: "v2",
    };
    api.list
      .mockResolvedValueOnce([
        version,
        { ...version, deleted: [], kind: "legacy", id: "old" },
        { ...version, deleted: [], actor: "agent", kind: "agent", id: "undo" },
      ])
      .mockResolvedValue([manual, version]);
    const { user } = setup();
    expect(
      await screen.findByText("Before the last agent edit"),
    ).toBeInTheDocument();
    expect(screen.getByText(/^Older backups .*42/)).toBeInTheDocument();
    expect(screen.getByText("Current")).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Save version" }));
    await user.type(screen.getByRole("textbox"), " Before migration ");
    await user.click(screen.getByRole("button", { name: "Save version" }));
    expect(api.save).toHaveBeenCalledWith("c", "Before migration");
    expect(await screen.findByText("Before migration")).toBeInTheDocument();
    expect(api.restore).not.toHaveBeenCalled();
  });

  it("previews only the deleted subtree first and confirms with that exact token", async () => {
    const { user, close } = setup();
    await user.click(await screen.findByText("Before deleting Refunds"));
    await screen.findByText("Added 3");
    expect(screen.getByText("Restore to Accounts / Today")).toBeInTheDocument();
    const selection = { version_id: "v", item_id: "refunds", parent_id: "f" };
    expect(api.preview).toHaveBeenCalledWith(selection);
    expect(api.restore).not.toHaveBeenCalled();
    await user.click(screen.getByRole("button", { name: "Restore folder" }));
    expect(api.restore).toHaveBeenCalledWith(selection, "verified");
    expect(close).toHaveBeenCalledOnce();
    expect(notifyCollectionRestore).not.toHaveBeenCalled();
  });

  it("asks where to restore a request when its original parent has gone", async () => {
    api.list.mockResolvedValue([
      {
        ...version,
        deleted: [{ ...folder, folder: false, parent_id: "gone" }],
      },
    ]);
    const { user } = setup();
    await user.click(await screen.findByText("Before deleting Refunds"));
    expect(
      screen.getByRole("button", { name: "Restore request" }),
    ).toBeDisabled();
    expect(api.preview).not.toHaveBeenCalled();
    const destination = screen.getByRole("combobox", {
      name: "Destination folder",
    });
    await user.selectOptions(destination, "c");
    expect(api.preview).toHaveBeenCalledWith({
      version_id: "v",
      item_id: "refunds",
      parent_id: null,
    });
    await user.selectOptions(destination, "f");
    expect(api.preview).toHaveBeenLastCalledWith({
      version_id: "v",
      item_id: "refunds",
      parent_id: "f",
    });
  });

  it("ignores a late selective preview when the user switches to a full restore", async () => {
    let finish!: (value: RestorePreviewIpc) => void;
    api.preview
      .mockImplementationOnce(
        () =>
          new Promise((resolve) => {
            finish = resolve;
          }),
      )
      .mockResolvedValueOnce({
        ...preview,
        token: "whole",
        counts: { variables: 2, grants: 1 },
        protected_changes: true,
        missing_variables: ["baseUrl"],
      });
    const { user } = setup();
    await user.click(await screen.findByText("Before deleting Refunds"));
    await user.selectOptions(screen.getByRole("combobox"), "");
    await act(async () => finish(preview));
    expect(
      screen.getByText(/authentication or protected settings/),
    ).toBeInTheDocument();
    expect(screen.getByText(/baseUrl/)).toBeInTheDocument();
    expect(
      screen.getByText(/agent send approval will be revoked/),
    ).toBeInTheDocument();
    await user.click(
      screen.getByRole("button", { name: "Restore collection" }),
    );
    expect(api.restore).toHaveBeenCalledWith(
      { version_id: "v", item_id: null, parent_id: null },
      "whole",
    );
    expect(notifyCollectionRestore).toHaveBeenCalledWith(["c"]);
  });

  it("requires a fresh confirmation after a conflict and never silently commits a refreshed preview", async () => {
    const { user, close } = setup();
    api.restore.mockRejectedValueOnce({
      type: "InvalidTarget",
      message: "Collection changed.",
    });
    api.preview
      .mockResolvedValueOnce(preview)
      .mockResolvedValueOnce({ ...preview, token: "updated" });
    await user.click(await screen.findByText("Before deleting Refunds"));
    await user.click(
      await screen.findByRole("button", { name: "Restore folder" }),
    );
    await waitFor(() => expect(api.preview).toHaveBeenCalledTimes(2));
    expect(screen.getByRole("alert")).toHaveTextContent("Collection changed.");
    expect(api.restore).toHaveBeenCalledTimes(1);
    expect(close).not.toHaveBeenCalled();
    await user.click(screen.getByRole("button", { name: "Restore folder" }));
    expect(api.restore).toHaveBeenLastCalledWith(expect.anything(), "updated");
  });

  it("shows all shared targets for clear and restore and disables unchanged restoration", async () => {
    api.list.mockResolvedValue([
      {
        ...version,
        reason: "transfer",
        deleted: [],
        targets: [target, { id: "two", name: "Other", missing: false }],
      },
    ]);
    api.preview.mockResolvedValue({ ...preview, unchanged: true });
    const { user } = setup();
    await user.click(await screen.findByText(/Before moving items between/));
    expect(await screen.findByText(/already matches/)).toBeInTheDocument();
    expect(
      screen.getByRole("button", { name: "Restore all collections" }),
    ).toBeDisabled();
    await user.click(screen.getByRole("button", { name: "Back" }));
    await user.click(
      await screen.findByRole("button", { name: "Clear history" }),
    );
    expect(screen.getByText(/shared versions.*Other/)).toBeInTheDocument();
    expect(api.clear).not.toHaveBeenCalled();
    await user.click(screen.getByRole("button", { name: "Clear history" }));
    expect(api.clear).toHaveBeenCalledWith("c", ["v"]);
  });

  it("clears only confirmed version IDs and requires another review when a new one appears", async () => {
    api.clear.mockRejectedValueOnce({
      type: "InvalidTarget",
      message: "Version list changed.",
    });
    const { user, close } = setup();
    await user.click(
      await screen.findByRole("button", { name: "Clear history" }),
    );
    api.list.mockResolvedValue([{ ...version, id: "new" }, version]);
    await user.click(screen.getByRole("button", { name: "Clear history" }));
    expect(await screen.findByRole("alert")).toHaveTextContent(
      "Version list changed.",
    );
    expect(api.clear).toHaveBeenCalledWith("c", ["v"]);
    expect(close).not.toHaveBeenCalled();
    await user.click(screen.getByRole("button", { name: "Back" }));
    await screen.findAllByText("Before deleting Refunds");
    await user.click(screen.getByRole("button", { name: "Clear history" }));
    await user.click(screen.getByRole("button", { name: "Clear history" }));
    expect(api.clear).toHaveBeenLastCalledWith("c", ["new", "v"]);
  });

  it("disambiguates deleted siblings with the same name and previews the selected ID", async () => {
    api.list.mockResolvedValue([
      {
        ...version,
        deleted: [
          { ...folder, id: "01a270aa-1000-7000-8000-0123456789ab" },
          { ...folder, id: "01a270aa-1000-7000-8000-0123456789ac" },
        ],
      },
    ]);
    const { user } = setup();
    await user.click(await screen.findByText("Before removing entries"));
    await user.selectOptions(
      screen.getByRole("combobox"),
      "Only Refunds · 456789ac",
    );
    expect(api.preview).toHaveBeenLastCalledWith({
      version_id: "v",
      item_id: "01a270aa-1000-7000-8000-0123456789ac",
      parent_id: "f",
    });
  });

  it("requires explicit removal when rolling back recovery of a previously absent collection", async () => {
    api.list.mockResolvedValue([
      { ...version, reason: "restore", deleted: [] },
    ]);
    api.preview.mockResolvedValue({
      ...preview,
      counts: { roots_removed: 1 },
      changes: [{ kind: "roots_removed", name: "Accounts" }],
    });
    const { user } = setup();
    await user.click(await screen.findByText("Before restoring a version"));
    const remove = await screen.findByRole("button", {
      name: "Remove collection",
    });
    expect(remove).toHaveAttribute("data-variant", "destructive");
    expect(api.restore).not.toHaveBeenCalled();
    await user.click(remove);
    expect(api.restore).toHaveBeenCalledWith(
      { version_id: "v", item_id: null, parent_id: null },
      "verified",
    );
  });

  it("can recover the last deleted collection with an empty live catalog", async () => {
    const deleted = {
      ...version,
      deleted: [],
      counts: { roots_removed: 1 },
      targets: [{ ...target, missing: true }],
    };
    api.list.mockResolvedValue([deleted]);
    const { user } = setup(true);
    await user.click(await screen.findByText("Accounts"));
    expect(api.list).toHaveBeenNthCalledWith(1, null);
    expect(api.list).toHaveBeenNthCalledWith(2, "c");
    expect(screen.queryByText("Current")).toBeNull();
    await user.click(await screen.findByText("Before deleting Accounts"));
    await user.click(
      await screen.findByRole("button", { name: "Restore collection" }),
    );
    expect(api.restore).toHaveBeenCalledWith(
      { version_id: "v", item_id: null, parent_id: null },
      "verified",
    );
  });
});
