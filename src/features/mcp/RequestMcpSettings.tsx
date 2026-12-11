import { Switch } from "@/components/ui/switch";
import { messages } from "@/lib/messages";
import { useMcpConfig } from "./McpConfigProvider";

const t = messages.settings.mcp;

export function RequestMcpSettings({
  requestId,
}: {
  requestId: string | null;
}) {
  const mcp = useMcpConfig();
  const saved = requestId !== null;
  const allowed = saved && mcp.isRequestAllowed(requestId);
  return (
    <div className="h-full overflow-auto p-3.5">
      <div className="flex items-start justify-between gap-4 rounded-md border border-border bg-card px-3 py-2.5">
        <div className="grid gap-0.5">
          <div className="text-[12.5px] text-foreground">{t.allowRequest}</div>
          <div className="text-[11px] leading-snug text-muted-foreground">
            {saved ? t.allowRequestHint : t.unsaved}
          </div>
        </div>
        <Switch
          checked={allowed}
          disabled={!saved || mcp.config === null}
          aria-label={t.allowRequest}
          onCheckedChange={() => {
            if (requestId) void mcp.toggleRequestAllowed(requestId);
          }}
        />
      </div>
      {mcp.config && !mcp.config.enabled ? (
        <p className="mt-2 text-[11px] leading-snug text-muted-foreground">
          {t.disabledNote}{" "}
          <button
            type="button"
            className="underline underline-offset-2 hover:text-foreground"
            onClick={mcp.openMcpSettings}
          >
            {t.openSettings}
          </button>
        </p>
      ) : null}
      {mcp.error && mcp.config === null ? (
        <p className="mt-2 text-[11px] text-destructive">{mcp.error}</p>
      ) : null}
    </div>
  );
}
