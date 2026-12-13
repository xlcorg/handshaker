import { beforeEach, describe, expect, it, vi } from "vitest";
import { act, render, screen } from "@testing-library/react";
import type { McpConfigIpc } from "@/ipc/bindings";
import { SidebarProvider } from "@/components/ui/sidebar";
import { messages } from "@/lib/messages";
import { McpConfigProvider } from "@/features/mcp/McpConfigProvider";
import { RequestRow } from "./RequestRow";
import type { TreeCallbacks } from "./treeTypes";
import type { ItemIpc } from "@/ipc/bindings";

const api = vi.hoisted(() => ({
  mcpConfigGet: vi.fn(),
  mcpConfigSet: vi.fn(),
  mcpBinaryPath: vi.fn(),
}));
vi.mock("@/ipc/client", () => api);

function req(): Extract<ItemIpc, { type: "request" }> {
  return {
    type: "request",
    id: "r1",
    name: "Get payment",
    template: {
      protocol: "grpc",
      address_template: "h:443",
      service: "p.v1.S",
      method: "GetX",
      body_template: "{}",
      metadata: [],
      auth: { kind: "none" },
      tls_override: null,
    },
    last_used_at: null,
    use_count: 0,
  };
}

function cb(): TreeCallbacks {
  return {
    open: new Set(),
    activeItemId: null,
    activeCollectionId: null,
    focusedId: null,
    editingId: null,
    onToggle: vi.fn(),
    onEditingChange: vi.fn(),
    onOpenRequest: vi.fn(),
    onOpenCollection: vi.fn(),
    onRenameItem: vi.fn(),
    onRenameCollection: vi.fn(),
    onDuplicateItem: vi.fn(),
    onRequestDeleteItem: vi.fn(),
    onRequestDeleteCollection: vi.fn(),
    onExportCollection: vi.fn(),
    onVersionHistory: vi.fn(),
    onAddRequest: vi.fn(),
    onAddHttpRequest: vi.fn(),
    onAddFolder: vi.fn(),
    onSetPinned: vi.fn(),
    dragId: null,
    dropHint: null,
    onDragStartItem: vi.fn(),
    onDragOverRow: vi.fn(),
    onDropRow: vi.fn(),
    onDragEndItem: vi.fn(),
  };
}

function loaded(over: Partial<McpConfigIpc> = {}): McpConfigIpc {
  return {
    enabled: true,
    allow_deletion: false,
    allowed_env_ids: [],
    allowed_request_ids: ["r1"],
    default_timeout_ms: 15_000,
    max_response_bytes: 65_536,
    extra_redacted_headers: [],
    ...over,
  };
}

beforeEach(() => {
  api.mcpConfigSet.mockReset();
  api.mcpBinaryPath.mockReset();
  api.mcpConfigGet.mockReset();
  api.mcpConfigSet.mockImplementation(async (config: McpConfigIpc) => config);
  api.mcpBinaryPath.mockResolvedValue({
    path: "handshaker-mcp",
    data_dir: "/tmp/hs",
    data_dir_is_default: true,
  });
});

describe("RequestRow MCP tag", () => {
  it("shows a quiet MCP tag when the request is allowed", async () => {
    api.mcpConfigGet.mockResolvedValue({ config: loaded(), environments: [] });
    render(
      <McpConfigProvider>
        <SidebarProvider>
          <RequestRow collectionId="c1" req={req()} cb={cb()} />
        </SidebarProvider>
      </McpConfigProvider>,
    );
    const tag = await screen.findByText(messages.settings.mcp.badge);
    expect(tag.className).not.toContain("opacity-40");
  });

  it("dims the tag when MCP is turned off", async () => {
    api.mcpConfigGet.mockResolvedValue({
      config: loaded({ enabled: false }),
      environments: [],
    });
    render(
      <McpConfigProvider>
        <SidebarProvider>
          <RequestRow collectionId="c1" req={req()} cb={cb()} />
        </SidebarProvider>
      </McpConfigProvider>,
    );
    const tag = await screen.findByText(messages.settings.mcp.badge);
    expect(tag.className).toContain("opacity-40");
  });

  it("omits the tag when the request is not allowed", async () => {
    api.mcpConfigGet.mockResolvedValue({
      config: loaded({ allowed_request_ids: [] }),
      environments: [],
    });
    render(
      <McpConfigProvider>
        <SidebarProvider>
          <RequestRow collectionId="c1" req={req()} cb={cb()} />
        </SidebarProvider>
      </McpConfigProvider>,
    );
    await act(async () => {
      await api.mcpConfigGet.mock.results[0]?.value;
    });
    expect(screen.getByText("Get payment")).toBeInTheDocument();
    expect(
      screen.queryByText(messages.settings.mcp.badge),
    ).not.toBeInTheDocument();
  });
});
