import { useEffect, useState } from "react";
import { AgentMark } from "@/components/ui/AgentMark";
import { messages } from "@/lib/messages";
import { cn } from "@/lib/cn";
import { agentBadgeState, useAgentPresence } from "./agentPresence";

export function AgentBadge() {
  const state = agentBadgeState(useAgentPresence());
  const busy = state === "running" || state === "finishing";
  const [sustained, setSustained] = useState(false);

  // All sessions share one busy interval, even when MCP is switched off mid-call.
  useEffect(() => {
    if (!busy) {
      setSustained(false);
      return;
    }
    const timer = setTimeout(() => setSustained(true), 180);
    return () => clearTimeout(timer);
  }, [busy]);

  if (state === "hidden") return null;
  const label = messages.shell.titlebar.agent[state];
  return (
    <span
      data-testid="agent-badge"
      data-state={state}
      role="img"
      title={label}
      aria-label={label}
      className={cn(
        "mr-1 inline-flex size-5 items-center justify-center text-muted-foreground",
        (state === "disabled" || state === "finishing") && "opacity-60",
      )}
    >
      <AgentMark active={busy && sustained} />
    </span>
  );
}
