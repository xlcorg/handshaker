import { useEffect, useState } from "react";
import type { AgentPresenceSnapshot } from "@/ipc/bindings";
import { agentPresenceGet } from "@/ipc/client";
import { onAgentPresenceChanged } from "@/ipc/events";

export type AgentBadgeState = "hidden" | "connected" | "running" | "disabled" | "finishing";

/** What the titlebar shows. No sessions hides the badge. */
export function agentBadgeState(snap: AgentPresenceSnapshot | null): AgentBadgeState {
  if (!snap || snap.sessions.length === 0) return "hidden";
  const busy = snap.sessions.some((session) => session.in_flight > 0);
  if (busy && !snap.mcp_enabled) return "finishing";
  if (busy) return "running";
  if (!snap.mcp_enabled) return "disabled";
  return "connected";
}

/**
 * Subscribe first, then read the snapshot. A revision older than one already
 * applied is ignored, so a slow `agent_presence_get` cannot cover a live event.
 */
export function useAgentPresence(): AgentPresenceSnapshot | null {
  const [snap, setSnap] = useState<AgentPresenceSnapshot | null>(null);
  useEffect(() => {
    let current = -1;
    let stop = () => {};
    let live = true;
    const apply = (next: AgentPresenceSnapshot) => {
      if (next.revision < current) return;
      current = next.revision;
      setSnap(next);
    };
    void (async () => {
      try {
        stop = await onAgentPresenceChanged((event) => apply(event.snapshot));
      } catch {
        return;
      }
      if (!live) {
        stop();
        return;
      }
      try {
        apply(await agentPresenceGet());
      } catch {
        // The desktop shell is not available.
      }
    })();
    return () => {
      live = false;
      stop();
    };
  }, []);
  return snap;
}
