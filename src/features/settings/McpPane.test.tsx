import { beforeEach, describe, expect, it, vi } from "vitest";
import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import type { CollectionIpc, McpConfigIpc } from "@/ipc/bindings";
import { messages } from "@/lib/messages";
import { McpConfigProvider } from "@/features/mcp/McpConfigProvider";
import { McpPane } from "./McpPane";

const t = messages.settings.mcp;

const baseConfig = (): McpConfigIpc => ({
  allow_deletion: false,
  enabled: false,
  allowed_env_ids: [],
  allowed_request_ids: [],
  default_timeout_ms: 15_000,
  max_response_bytes: 65_536,
  extra_redacted_headers: [],
});

const tree = [
  {
    id: "c1",
    name: "Payments",
    items: [
      {
        type: "folder",
        id: "f1",
        name: "v1",
        expanded: true,
        items: [
          {
            type: "request",
            id: "r1",
            name: "Get payment",
            template: { protocol: "grpc", method: "GetPayment" },
          },
        ],
      },
      {
        type: "request",
        id: "r2",
        name: "List",
        template: { protocol: "http", method: "GET" },
      },
    ],
  },
] as unknown as CollectionIpc[];

const api = vi.hoisted(() => ({
  mcpConfigGet: vi.fn(),
  mcpConfigSet: vi.fn(),
  mcpBinaryPath: vi.fn(),
}));

vi.mock("@/ipc/client", () => api);
vi.mock("@/features/catalog/CatalogProvider", () => ({
  useCatalog: () => ({ tree }),
}));

function renderPane() {
  return render(
    <McpConfigProvider>
      <McpPane />
    </McpConfigProvider>,
  );
}

beforeEach(() => {
  api.mcpConfigGet.mockReset();
  api.mcpConfigSet.mockReset();
  api.mcpBinaryPath.mockReset();
  api.mcpConfigGet.mockResolvedValue({
    config: baseConfig(),
    environments: [{ name: "prod", id: "env-prod" }],
  });
  api.mcpConfigSet.mockImplementation(async (config: McpConfigIpc) => config);
  api.mcpBinaryPath.mockResolvedValue({
    path: "/opt/handshaker-mcp",
    data_dir: "/tmp/hs",
    data_dir_is_default: false,
  });
});

describe("McpPane", () => {
  it("toggles the master switch, an environment, and a folder of requests", async () => {
    const user = userEvent.setup();
    renderPane();

    const master = await screen.findByRole("switch", { name: t.enableTitle });
    expect(master).toHaveAttribute("aria-checked", "false");
    expect(screen.getByText(t.enableHint)).toBeInTheDocument();
    expect(screen.queryByText(t.environmentsEmpty)).not.toBeInTheDocument();

    await user.click(master);
    await waitFor(() => {
      expect(api.mcpConfigSet).toHaveBeenCalledWith(
        expect.objectContaining({ enabled: true }),
      );
    });
    expect(master).toHaveAttribute("aria-checked", "true");

    await user.click(screen.getByRole("checkbox", { name: "prod" }));
    await waitFor(() => {
      expect(api.mcpConfigSet).toHaveBeenCalledWith(
        expect.objectContaining({ allowed_env_ids: ["env-prod"] }),
      );
    });

    const folder = screen.getByRole("checkbox", { name: "v1" });
    expect(folder).toHaveAttribute("aria-checked", "false");
    await user.click(folder);
    await waitFor(() => {
      expect(
        screen.getByRole("checkbox", { name: "Get payment" }),
      ).toHaveAttribute("aria-checked", "true");
    });
    expect(screen.getByRole("checkbox", { name: "Payments" })).toHaveAttribute(
      "aria-checked",
      "mixed",
    );
    expect(screen.getByText("gRPC")).toBeInTheDocument();
    expect(screen.getByText("GET")).toBeInTheDocument();
  });

  it("selects every saved request and copies a snippet that includes --data-dir", async () => {
    const user = userEvent.setup();
    const writeText = vi
      .spyOn(navigator.clipboard, "writeText")
      .mockResolvedValue(undefined);
    renderPane();

    await screen.findByRole("switch", { name: t.enableTitle });
    await user.click(screen.getByRole("button", { name: t.selectAll }));
    await waitFor(() => {
      expect(api.mcpConfigSet).toHaveBeenCalledWith(
        expect.objectContaining({ allowed_request_ids: ["r1", "r2"] }),
      );
    });

    expect(screen.getByLabelText(t.snippetLabel).textContent).toContain(
      "--data-dir",
    );
    expect(screen.getByLabelText(t.snippetLabel).textContent).toContain(
      "/opt/handshaker-mcp",
    );

    await user.click(screen.getByRole("button", { name: t.copy }));
    await waitFor(() => {
      expect(writeText).toHaveBeenCalledWith(
        expect.stringContaining("/tmp/hs"),
      );
    });
    expect(screen.getByRole("button", { name: t.copied })).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: t.clear }));
    await waitFor(() => {
      expect(api.mcpConfigSet).toHaveBeenCalledWith(
        expect.objectContaining({ allowed_request_ids: [] }),
      );
    });
  });

  it("shows the empty note when there are no environments", async () => {
    api.mcpConfigGet.mockResolvedValue({
      config: baseConfig(),
      environments: [],
    });
    renderPane();
    expect(await screen.findByText(t.environmentsEmpty)).toBeInTheDocument();
  });

  it("keeps deletion off until explicitly enabled and keeps send grants separate", async () => {
    const user = userEvent.setup();
    renderPane();
    const master = await screen.findByRole("switch", { name: t.enableTitle });
    await user.click(master);
    expect(screen.getAllByRole("switch")).toHaveLength(2);
    expect(screen.queryByRole("combobox")).not.toBeInTheDocument();
    const deletion = screen.getByRole("switch", { name: t.allowDeletion });
    expect(deletion).toHaveAttribute("aria-checked", "false");
    await user.click(deletion);
    await waitFor(() =>
      expect(api.mcpConfigSet).toHaveBeenLastCalledWith({
        ...baseConfig(),
        enabled: true,
        allow_deletion: true,
      }),
    );
    await user.click(screen.getByRole("checkbox", { name: "Payments" }));
    await user.click(screen.getByRole("checkbox", { name: "Get payment" }));
    await user.click(deletion);
    await waitFor(() =>
      expect(api.mcpConfigSet).toHaveBeenLastCalledWith({
        ...baseConfig(),
        enabled: true,
        allowed_request_ids: ["r2"],
      }),
    );
  });

  it.each([
    ["RecoveryRequired", t.recovery],
    ["ConfigCorrupt", t.unreadable],
    ["Persistence", t.loadFailed],
  ])("explains a failed load with %s", async (type, text) => {
    api.mcpConfigGet.mockRejectedValue({ type, message: "detail" });
    renderPane();
    expect(await screen.findByText(text)).toBeInTheDocument();
  });

  it("keeps the restart advice when a save and its reload both hit a pending commit", async () => {
    const user = userEvent.setup();
    renderPane();
    const master = await screen.findByRole("switch", { name: t.enableTitle });
    const pending = { type: "RecoveryRequired", message: "restart" };
    api.mcpConfigSet.mockRejectedValue(pending);
    api.mcpConfigGet.mockRejectedValue(pending);
    await user.click(master);
    expect(await screen.findByText(t.recovery)).toBeInTheDocument();
  });
});
