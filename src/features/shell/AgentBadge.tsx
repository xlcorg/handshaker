import { messages } from "@/lib/messages";
import { cn } from "@/lib/cn";
import { agentBadgeState, useAgentPresence, type AgentBadgeState } from "./agentPresence";

const label: Record<Exclude<AgentBadgeState, "hidden">, string> = {
  connected: messages.shell.titlebar.agent.connected,
  running: messages.shell.titlebar.agent.running,
  disabled: messages.shell.titlebar.agent.disabled,
  finishing: messages.shell.titlebar.agent.finishing,
};

export function AgentBadge() {
  const state = agentBadgeState(useAgentPresence());
  if (state === "hidden") return null;
  const quiet = state === "disabled" || state === "finishing";
  return (
    <span
      data-testid="agent-badge"
      data-state={state}
      className={cn(
        "mr-1 inline-flex h-5 max-w-[16rem] items-center truncate rounded-full border px-2 text-[11px]",
        quiet ? "border-border text-muted-foreground" : "border-ok/40 bg-ok/10 text-foreground",
      )}
    >
      {label[state]}
    </span>
  );
}
