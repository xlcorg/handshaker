import { beforeEach, describe, expect, it, vi } from "vitest";
import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import type { CollectionVersionIpc, RestorePreviewIpc } from "@/ipc/bindings";
import { collectionHistory } from "@/ipc/collectionHistory";
import { catalogEdits } from "./catalogEdits";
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
vi.mock("@/ipc/client", () => ({ ipc: {} }));
const refresh = vi.spyOn(catalogEdits, "refresh").mockResolvedValue(true);
vi.mock("sonner", () => ({ toast: { success: vi.fn() } }));

const api = vi.mocked(collectionHistory);
const target = { id: "c", name: "Accounts", missing: false };
const version: CollectionVersionIpc = {
  id: "v",
  created_at_ms: 100,
  kind: "automatic",
  reason: "edit",
  actor: "user",
  label: null,
  counts: { added: 3 },
  targets: [target],
  bytes: 42,
  parent_id: null,
  current: false,
  working_changes: false,
};
const current = {
  ...version,
  id: "now",
  created_at_ms: 200,
  parent_id: "v",
  current: true,
  counts: { removed: 1 },
};
const preview: RestorePreviewIpc = {
  token: "verified",
  counts: { added: 1 },
  changes: [{ name: "Refunds", kind: "added" }],
  targets: [target],
  reset: false,
  unchanged: false,
  missing_variables: [],
  protected_changes: false,
};
function setup() {
  const close = vi.fn();
  const user = userEvent.setup({ pointerEventsCheck: 0 });
  render(<CollectionHistoryDialog collections={[]} onClose={close} />);
  return { close, user };
}

beforeEach(() => {
  vi.resetAllMocks();
  api.list.mockResolvedValue([version, current]);
  api.preview.mockResolvedValue(preview);
  api.save.mockResolvedValue("v2");
  api.restore.mockResolvedValue(null);
  api.clear.mockResolvedValue(null);
});

describe("Catalog version history", () => {
  it("orders catalog states by time and marks the active version in place", async () => {
    const { user } = setup();
    const row = await screen.findByRole("button", { name: /Deleted items/ });
    expect(row).toHaveAttribute("aria-current", "true");
    expect(row).toBeDisabled();
    expect(row).toHaveTextContent("Accounts");
    expect(within(row).getByText("Current")).toBeInTheDocument();
    expect(screen.queryByText(/^Before/)).toBeNull();
    await user.click(row);
    expect(api.preview).not.toHaveBeenCalled();
    expect(api.list).toHaveBeenCalledWith();
  });

  it("saves a named state of the whole catalog even if no live collection remains", async () => {
    api.list.mockResolvedValueOnce([]).mockResolvedValue([{ ...current, kind: "manual", label: "Migration" }]);
    const { user } = setup();
    await screen.findByText(/No versions yet/);
    await user.click(screen.getByRole("button", { name: "Save version" }));
    await user.type(screen.getByRole("textbox"), " Migration ");
    await user.click(screen.getByRole("button", { name: "Save version" }));
    expect(api.save).toHaveBeenCalledWith("Migration");
    expect(await screen.findByText("Migration")).toBeInTheDocument();
    expect(api.restore).not.toHaveBeenCalled();
  });

  it("lists the history again when only its active point changed", async () => {
    const user = userEvent.setup({ pointerEventsCheck: 0 });
    const { rerender } = render(<CollectionHistoryDialog collections={[]} onClose={vi.fn()} />);
    expect(await screen.findByRole("button", { name: /Deleted items/ })).toBeDisabled();
    api.list.mockResolvedValue([{ ...version, current: true }, { ...current, current: false }]);
    // Each catalog change publishes a new tree, even over identical collections.
    rerender(<CollectionHistoryDialog collections={[]} onClose={vi.fn()} />);
    await waitFor(() => expect(screen.getByRole("button", { name: /Added items/ })).toBeDisabled());
    await user.click(screen.getByRole("button", { name: /Deleted items/ }));
    expect(api.preview).toHaveBeenCalledWith("now");
  });

  it("returns to the catalog before deletion, previews all affected roots and never saves on switch", async () => {
    const other = { id: "c2", name: "Payments", missing: true };
    api.list.mockResolvedValue([version, { ...current, targets: [other], counts: { roots_removed: 1 } }]);
    api.preview.mockResolvedValue({
      ...preview,
      targets: [target, other],
      counts: { roots_added: 1, variables: 2, grants: 1 },
      protected_changes: true,
      missing_variables: ["baseUrl"],
    });
    const { user, close } = setup();
    expect(await screen.findByText("Deleted collection")).toBeInTheDocument();
    await user.click(screen.getByText("Added items"));
    expect(await screen.findByText("Accounts, Payments")).toBeInTheDocument();
    expect(screen.getByText(/authentication or protected settings/)).toBeInTheDocument();
    expect(screen.getByText(/baseUrl/)).toBeInTheDocument();
    expect(screen.getByText(/agent send approval will be revoked/)).toBeInTheDocument();
    expect(api.preview).toHaveBeenCalledWith("v");
    expect(api.restore).not.toHaveBeenCalled();
    await user.click(screen.getByRole("button", { name: "Switch version" }));
    expect(api.restore).toHaveBeenCalledWith("v", "verified");
    expect(api.save).not.toHaveBeenCalled();
    expect(refresh).toHaveBeenCalledOnce();
    expect(close).toHaveBeenCalledOnce();
  });

  it("keeps the previous continuation available, including both sides of a fork", async () => {
    const touched = [target, { ...target, id: "two", name: "Billing" }];
    api.list.mockResolvedValue([
      version,
      current,
      {
        ...version,
        id: "prior",
        actor: "agent",
        reason: "move_items_between_collections",
        targets: touched,
        parent_id: "v",
        created_at_ms: 150,
      },
    ]);
    const { user } = setup();
    const branch = await screen.findByRole("button", { name: /Other branch/ });
    expect(branch).toHaveTextContent("Moved items between collections");
    expect(branch).toHaveTextContent("Accounts, Billing");
    expect(screen.getAllByText(/From “Added items”/)).toHaveLength(2);
    await user.click(branch);
    expect(api.preview).toHaveBeenCalledWith("prior");
  });

  it("allows moving forward after a rollback even when the data is identical", async () => {
    api.list.mockResolvedValue([
      { ...version, current: true },
      { ...current, current: false },
    ]);
    api.preview.mockResolvedValue({ ...preview, unchanged: true });
    const { user } = setup();
    await user.click(await screen.findByText("Later version"));
    await screen.findByText(/collections are identical/);
    await user.click(screen.getByRole("button", { name: "Switch version" }));
    expect(api.restore).toHaveBeenCalledWith("now", "verified");
    expect(api.save).not.toHaveBeenCalled();
  });

  it("distinguishes resetting a modified current version from switching to a different one", async () => {
    api.list.mockResolvedValue([{ ...current, working_changes: true }, version]);
    api.preview.mockResolvedValue({ ...preview, reset: true });
    const { user } = setup();
    await user.click(await screen.findByText("With edits"));
    expect(await screen.findByRole("alert")).toHaveTextContent(/Resetting discards edits/);
    const reset = screen.getByRole("button", { name: "Reset to saved version" });
    expect(reset).toHaveAttribute("data-variant", "destructive");
    expect(api.restore).not.toHaveBeenCalled();
    await user.click(reset);
    expect(api.restore).toHaveBeenCalledWith("now", "verified");
  });

  it("requires a fresh confirmation if the preview becomes stale, including a change to reset", async () => {
    const { user, close } = setup();
    api.restore.mockRejectedValueOnce({ type: "InvalidTarget", message: "Catalog changed." });
    api.preview.mockResolvedValueOnce(preview).mockResolvedValueOnce({ ...preview, reset: true, token: "updated" });
    await user.click(await screen.findByText("Added items"));
    await user.click(await screen.findByRole("button", { name: "Switch version" }));
    const reset = await screen.findByRole("button", { name: "Reset to saved version" });
    expect(api.preview).toHaveBeenCalledTimes(2);
    expect(screen.getByText(/Catalog changed/)).toBeInTheDocument();
    expect(api.restore).toHaveBeenCalledTimes(1);
    expect(close).not.toHaveBeenCalled();
    await user.click(reset);
    expect(api.restore).toHaveBeenLastCalledWith("v", "updated");
  });

  it.each(["legacy", "agent"])(
    "separates %s recovery copies from versions and warns about partial replacement",
    async (kind) => {
      api.list.mockResolvedValue([current, { ...version, kind, actor: "agent", counts: {}, parent_id: current.id }]);
      const { user } = setup();
      const copies = await screen.findByText(/^Recovery copies · 42/);
      expect(copies).toBeInTheDocument();
      expect(screen.queryByText("Later version")).toBeNull();
      await user.click(screen.getByText(kind === "legacy" ? "Older backup" : "Agent recovery copy"));
      expect(await screen.findByRole("alert")).toHaveTextContent(/creates a new catalog version/);
      expect(screen.queryByRole("button", { name: "Switch version" })).toBeNull();
      await user.click(screen.getByRole("button", { name: "Restore copy" }));
      expect(api.restore).toHaveBeenCalledWith("v", "verified");
    },
  );

  it("does not commit an unchanged copy or an invalid version", async () => {
    api.list.mockResolvedValue([current, { ...version, kind: "legacy" }]);
    api.preview
      .mockRejectedValueOnce({ message: "Backup unavailable." })
      .mockResolvedValue({ ...preview, unchanged: true });
    const { user } = setup();
    await user.click(await screen.findByText("Older backup"));
    expect(await screen.findByRole("alert")).toHaveTextContent("Backup unavailable.");
    expect(screen.getByRole("button", { name: "Restore copy" })).toBeDisabled();
    await user.click(screen.getByRole("button", { name: "Try again" }));
    await screen.findByText(/already matches/);
    expect(screen.getByRole("button", { name: "Restore copy" })).toBeDisabled();
    expect(api.restore).not.toHaveBeenCalled();
  });

  it("clears every confirmed version and copy and rejects concurrent changes", async () => {
    api.clear.mockRejectedValueOnce({ type: "InvalidTarget", message: "Version list changed." });
    const { user } = setup();
    await user.click(await screen.findByRole("button", { name: "Clear history" }));
    expect(await screen.findByText(/all collections on this device/)).toBeInTheDocument();
    expect(api.clear).not.toHaveBeenCalled();
    api.list.mockResolvedValue([current, version, { ...version, id: "copy", kind: "legacy" }]);
    await user.click(screen.getByRole("button", { name: "Clear history" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("Version list changed.");
    expect(api.clear).toHaveBeenCalledWith(["now", "v"]);
    await user.click(screen.getByRole("button", { name: "Back" }));
    await screen.findByText("Older backup");
    await user.click(screen.getByRole("button", { name: "Clear history" }));
    await user.click(screen.getByRole("button", { name: "Clear history" }));
    await waitFor(() => expect(api.clear).toHaveBeenLastCalledWith(["now", "v", "copy"]));
  });
});
