import { describe, expect, it, vi } from "vitest";
import { act, render, screen, waitFor } from "@testing-library/react";
import type { AgentPresenceChanged, AgentPresenceSnapshot } from "@/ipc/bindings";
import { messages } from "@/lib/messages";

const api = vi.hoisted(() => ({
  agentPresenceGet: vi.fn<() => Promise<AgentPresenceSnapshot>>(),
  onAgentPresenceChanged: vi.fn<(handler: (event: AgentPresenceChanged) => void) => Promise<() => void>>(),
}));

vi.mock("@/ipc/client", () => ({ agentPresenceGet: api.agentPresenceGet }));
vi.mock("@/ipc/events", () => ({ onAgentPresenceChanged: api.onAgentPresenceChanged }));

import { AgentBadge } from "./AgentBadge";
import { agentBadgeState } from "./agentPresence";

const connected: AgentPresenceSnapshot = {
  revision: 2,
  catalog_revision: 0, mcp_enabled: true,
  sessions: [{ session_id: "s", client: "cursor", in_flight: 0 }],
};

describe("agentBadgeState", () => {
  it("hides the badge when nobody is connected", () => {
    expect(agentBadgeState(null)).toBe("hidden");
    expect(agentBadgeState({ revision: 1, catalog_revision: 0, mcp_enabled: true, sessions: [] })).toBe("hidden");
  });

  it("names the four visible states", () => {
    const session = { session_id: "s", client: "cursor", in_flight: 0 };
    const busy = { ...session, in_flight: 1 };
    expect(agentBadgeState({ revision: 1, catalog_revision: 0, mcp_enabled: true, sessions: [session] })).toBe("connected");
    expect(agentBadgeState({ revision: 1, catalog_revision: 0, mcp_enabled: true, sessions: [busy] })).toBe("running");
    expect(agentBadgeState({ revision: 1, catalog_revision: 0, mcp_enabled: false, sessions: [session] })).toBe("disabled");
    expect(agentBadgeState({ revision: 1, catalog_revision: 0, mcp_enabled: false, sessions: [busy] })).toBe("finishing");
  });
});

describe("AgentBadge subscription", () => {
  it("subscribes before the snapshot and ignores an older revision", async () => {
    const order: string[] = [];
    let handler: (event: AgentPresenceChanged) => void = () => {};
    let release: (snap: AgentPresenceSnapshot) => void = () => {};
    api.onAgentPresenceChanged.mockImplementation(async (next) => {
      order.push("listen");
      handler = next;
      return () => {};
    });
    api.agentPresenceGet.mockImplementation(() => {
      order.push("get");
      return new Promise((resolve) => {
        release = resolve;
      });
    });

    render(<AgentBadge />);
    await waitFor(() => expect(order).toEqual(["listen", "get"]));
    await act(async () => {
      handler({ snapshot: connected });
      release({ revision: 1, catalog_revision: 0, mcp_enabled: false, sessions: [] });
    });

    expect(await screen.findByTestId("agent-badge")).toHaveAccessibleName(messages.shell.titlebar.agent.connected);
    expect(screen.getByTestId("agent-badge")).toHaveAttribute("data-state", "connected");
  });

  it("animates only sustained activity and stays active until the last call ends", async () => {
    let emit: (event: AgentPresenceChanged) => void = () => {};
    api.onAgentPresenceChanged.mockImplementation(async (handler) => {
      emit = handler;
      return () => {};
    });
    api.agentPresenceGet.mockResolvedValue(connected);
    render(<AgentBadge />);
    const badge = await screen.findByTestId("agent-badge");
    const active = () => badge.querySelector('[data-active="true"]');
    const update = (revision: number, counts: number[], enabled = true) =>
      act(() => emit({ snapshot: {
        revision,
        catalog_revision: 0, mcp_enabled: enabled,
        sessions: counts.map((in_flight, index) => ({
          session_id: String(index), client: "cursor", in_flight,
        })),
      } }));
    vi.useFakeTimers();
    try {
      update(3, [1]);
      act(() => { vi.advanceTimersByTime(100); });
      expect(active()).toBeNull();
      update(4, [0]);
      act(() => { vi.advanceTimersByTime(200); });
      expect(active()).toBeNull();
      update(5, [1]);
      act(() => { vi.advanceTimersByTime(100); });
      update(6, [1, 1]);
      act(() => { vi.advanceTimersByTime(80); });
      expect(active()).toBeInTheDocument();
      update(7, [0, 1], false);
      expect(active()).toBeInTheDocument();
      expect(badge).toHaveAccessibleName(messages.shell.titlebar.agent.finishing);
      update(8, [0], false);
      expect(active()).toBeNull();
      expect(badge).toHaveAccessibleName(messages.shell.titlebar.agent.disabled);
      update(9, []);
      expect(badge).not.toBeInTheDocument();
    } finally {
      vi.useRealTimers();
    }
  });
});
