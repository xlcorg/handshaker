import type { ReactElement } from "react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { TooltipProvider } from "@/components/ui/tooltip";
import type { McpConfigIpc } from "@/ipc/bindings";
import { messages } from "@/lib/messages";
import { McpConfigProvider } from "./McpConfigProvider";
import { RequestTabs } from "@/features/workflow/RequestTabs";
import { HttpRequestTabs } from "@/features/http/HttpRequestTabs";
import { newStep } from "@/features/workflow/model";
import { EMPTY_HTTP_TEMPLATE } from "@/features/http/model";

const t = messages.settings.mcp;

vi.mock("@/features/invoke/BodyEditor", () => ({
  BodyEditor: () => <div data-testid="body-editor" />,
}));
vi.mock("@/features/http/HttpBodyEditor", () => ({
  HttpBodyEditor: () => <div />,
}));

const api = vi.hoisted(() => ({
  mcpConfigGet: vi.fn(),
  mcpConfigSet: vi.fn(),
  mcpBinaryPath: vi.fn(),
}));
vi.mock("@/ipc/client", () => api);

const config = (): McpConfigIpc => ({
  enabled: false,
  allow_deletion: false,
  allowed_env_ids: [],
  allowed_request_ids: [],
  default_timeout_ms: 15_000,
  max_response_bytes: 65_536,
  extra_redacted_headers: [],
});

function renderWithProvider(ui: ReactElement) {
  return render(
    <TooltipProvider>
      <McpConfigProvider onOpenSettings={openSettings}>{ui}</McpConfigProvider>
    </TooltipProvider>,
  );
}

const openSettings = vi.fn();

beforeEach(() => {
  openSettings.mockReset();
  api.mcpConfigGet.mockReset();
  api.mcpConfigSet.mockReset();
  api.mcpBinaryPath.mockReset();
  api.mcpConfigGet.mockResolvedValue({ config: config(), environments: [] });
  api.mcpConfigSet.mockImplementation(async (next: McpConfigIpc) => next);
  api.mcpBinaryPath.mockResolvedValue({
    path: "handshaker-mcp",
    data_dir: "/tmp/hs",
    data_dir_is_default: true,
  });
});

describe("per-request MCP settings", () => {
  it("adds a Settings tab on a gRPC request and toggles its allowlist entry", async () => {
    const user = userEvent.setup();
    const step = newStep({
      address: "h",
      tls: false,
      service: "S",
      method: "M",
      requestJson: "{}",
    });
    renderWithProvider(
      <RequestTabs
        step={step}
        serviceAuth={{ kind: "none" }}
        onBody={vi.fn()}
        onMetadata={vi.fn()}
        requestId="r1"
      />,
    );

    await user.click(await screen.findByRole("tab", { name: t.tab }));
    const toggle = await screen.findByRole("switch", { name: t.allowRequest });
    await waitFor(() => expect(toggle).toBeEnabled());
    expect(toggle).toHaveAttribute("aria-checked", "false");
    expect(screen.getByText(t.disabledNote)).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: t.openSettings }));
    expect(openSettings).toHaveBeenCalledTimes(1);

    await user.click(toggle);
    await waitFor(() => {
      expect(api.mcpConfigSet).toHaveBeenCalledWith(
        expect.objectContaining({
          allowed_request_ids: ["r1"],
          enabled: false,
        }),
      );
    });
    expect(toggle).toHaveAttribute("aria-checked", "true");
  });

  it("adds the same Settings tab on an HTTP request and explains an unsaved draft", async () => {
    const user = userEvent.setup();
    renderWithProvider(
      <HttpRequestTabs
        draftId="d1"
        template={EMPTY_HTTP_TEMPLATE}
        collection={null}
        onChange={vi.fn()}
        requestId={null}
      />,
    );

    await user.click(await screen.findByRole("tab", { name: t.tab }));
    expect(screen.getByText(t.unsaved)).toBeInTheDocument();
    expect(screen.getByRole("switch", { name: t.allowRequest })).toBeDisabled();
  });
});
