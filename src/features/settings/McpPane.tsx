import { useEffect, useState, type ReactNode } from "react";
import type { CollectionIpc, ItemIpc, SavedRequestIpc } from "@/ipc/bindings";
import { Button } from "@/components/ui/button";
import { Checkbox } from "@/components/ui/checkbox";
import { Input } from "@/components/ui/input";
import { Switch } from "@/components/ui/switch";
import { useCatalog } from "@/features/catalog/CatalogProvider";
import { HttpMethodBadge } from "@/features/http/HttpMethodBadge";
import { GRPC_METHOD_MARK } from "@/features/http/model";
import {
  bytesFromKib,
  mcpCursorSnippet,
  parseRedactedHeaders,
  timeoutMsFromSeconds,
} from "@/features/mcp/mcpModel";
import { useMcpConfig } from "@/features/mcp/McpConfigProvider";
import { messages } from "@/lib/messages";
import { cn } from "@/lib/cn";
import { CatalogPermissions } from "./CatalogPermissions";
import { SettingsGroup, SettingsRow } from "./SettingsDialog";

const t = messages.settings.mcp;

function requestIds(items: ItemIpc[]): string[] {
  const ids: string[] = [];
  for (const item of items) {
    if (item.type === "request") ids.push(item.id);
    else ids.push(...requestIds(item.items));
  }
  return ids;
}

function checkState(
  ids: string[],
  allowed: ReadonlySet<string>,
): boolean | "indeterminate" {
  if (ids.length === 0) return false;
  let n = 0;
  for (const id of ids) if (allowed.has(id)) n += 1;
  if (n === 0) return false;
  if (n === ids.length) return true;
  return "indeterminate";
}

function MethodPill({ req }: { req: SavedRequestIpc }) {
  if (req.template.protocol === "http") {
    return (
      <HttpMethodBadge method={req.template.method} className="text-[9px]" />
    );
  }
  return (
    <span className="font-mono text-[9px] font-semibold text-grpc">
      {GRPC_METHOD_MARK}
    </span>
  );
}

function AllowTree({
  items,
  depth,
  allowed,
  onToggleIds,
}: {
  items: ItemIpc[];
  depth: number;
  allowed: ReadonlySet<string>;
  onToggleIds: (ids: string[], turnOn: boolean) => void;
}) {
  return (
    <ul className="grid gap-0.5">
      {items.map((item) => {
        if (item.type === "folder") {
          const ids = requestIds(item.items);
          const state = checkState(ids, allowed);
          return (
            <li key={item.id}>
              <CheckRow
                depth={depth}
                label={item.name}
                checked={state}
                disabled={ids.length === 0}
                onToggle={() => onToggleIds(ids, state !== true)}
              />
              <AllowTree
                items={item.items}
                depth={depth + 1}
                allowed={allowed}
                onToggleIds={onToggleIds}
              />
            </li>
          );
        }
        return (
          <li key={item.id}>
            <CheckRow
              depth={depth}
              label={item.name || item.template.method}
              checked={allowed.has(item.id)}
              onToggle={() => onToggleIds([item.id], !allowed.has(item.id))}
              pill={<MethodPill req={item} />}
            />
          </li>
        );
      })}
    </ul>
  );
}

function CheckRow({
  depth,
  label,
  checked,
  disabled,
  onToggle,
  pill,
}: {
  depth: number;
  label: string;
  checked: boolean | "indeterminate";
  disabled?: boolean;
  onToggle: () => void;
  pill?: ReactNode;
}) {
  return (
    <label
      className={cn(
        "flex items-center gap-2 rounded-md py-1 pr-1 text-[12.5px] text-foreground",
        disabled ? "opacity-50" : "hover:bg-accent/40",
      )}
      style={{ paddingLeft: 8 + depth * 16 }}
    >
      <Checkbox
        checked={checked}
        disabled={disabled}
        aria-label={label}
        onCheckedChange={onToggle}
      />
      {pill}
      <span className="min-w-0 flex-1 truncate">{label}</span>
    </label>
  );
}

function NumberCommit({
  label,
  suffix,
  value,
  min,
  max,
  onCommit,
}: {
  label: string;
  suffix: string;
  value: number;
  min: number;
  max: number;
  onCommit: (raw: string) => void;
}) {
  const [draft, setDraft] = useState(String(value));
  const [focused, setFocused] = useState(false);
  useEffect(() => {
    if (!focused) setDraft(String(value));
  }, [value, focused]);
  return (
    <div className="flex items-center gap-1">
      <Input
        aria-label={label}
        type="number"
        min={min}
        max={max}
        value={draft}
        onChange={(e) => setDraft(e.target.value)}
        onFocus={() => setFocused(true)}
        onBlur={() => {
          setFocused(false);
          onCommit(draft);
        }}
        onKeyDown={(e) => {
          if (e.key === "Enter") e.currentTarget.blur();
        }}
        className="h-8 w-20 font-mono text-xs"
      />
      <span className="text-xs text-muted-foreground">{suffix}</span>
    </div>
  );
}

export function McpPane() {
  const mcp = useMcpConfig();
  const { tree } = useCatalog();
  const [copyState, setCopyState] = useState<"idle" | "copied" | "failed">(
    "idle",
  );
  const [headerText, setHeaderText] = useState("");
  const [headerFocused, setHeaderFocused] = useState(false);

  useEffect(() => {
    void mcp.reload();
  }, [mcp.reload]);

  const config = mcp.config;
  useEffect(() => {
    if (!headerFocused && config) {
      setHeaderText(config.extra_redacted_headers.join(", "));
    }
  }, [config, headerFocused]);

  if (mcp.loading && !config) {
    return <p className="text-[11px] text-muted-foreground">{t.loading}</p>;
  }
  if (!config) {
    return (
      <p className="text-[11px] text-destructive">
        {mcp.error ?? t.loadFailed}
      </p>
    );
  }

  const allowed = new Set(config.allowed_request_ids);
  const allRequestIds = tree.flatMap((collection) =>
    requestIds(collection.items),
  );

  const setIds = (ids: string[]) => {
    void mcp.updateConfig({ allowed_request_ids: ids });
  };
  const toggleIds = (ids: string[], turnOn: boolean) => {
    const next = new Set(config.allowed_request_ids);
    for (const id of ids) {
      if (turnOn) next.add(id);
      else next.delete(id);
    }
    setIds([...next]);
  };
  const toggleEnv = (id: string) => {
    const has = config.allowed_env_ids.includes(id);
    const allowed_env_ids = has
      ? config.allowed_env_ids.filter((item) => item !== id)
      : [...config.allowed_env_ids, id];
    void mcp.updateConfig({ allowed_env_ids });
  };

  const snippet = mcp.binaryPath ? mcpCursorSnippet(mcp.binaryPath) : "";
  const copy = async () => {
    if (!snippet) return;
    try {
      await navigator.clipboard.writeText(snippet);
      setCopyState("copied");
      window.setTimeout(() => setCopyState("idle"), 2000);
    } catch {
      setCopyState("failed");
    }
  };

  return (
    <div className="grid gap-5" aria-busy={mcp.saving}>
      {mcp.error ? (
        <p className="text-[11px] text-destructive">{mcp.error}</p>
      ) : null}
      <div className="flex items-start justify-between gap-4 border-b border-border/60 pb-3">
        <div className="grid gap-0.5">
          <h3 className="text-xs font-semibold tracking-wide text-foreground/85">
            {t.enableTitle}
          </h3>
          <p className="text-[11px] leading-snug text-muted-foreground">
            {t.enableHint}
          </p>
        </div>
        <Switch
          checked={config.enabled}
          aria-label={t.enableTitle}
          onCheckedChange={(enabled) => void mcp.updateConfig({ enabled })}
        />
      </div>

      {config.catalog && (
        <CatalogPermissions access={config.catalog} tree={tree} save={catalog => void mcp.updateConfig({ catalog })} />
      )}
      <SettingsGroup title={t.environments}>
        {mcp.environments.length === 0 ? (
          <p className="text-[11px] text-muted-foreground">
            {t.environmentsEmpty}
          </p>
        ) : (
          <ul className="grid gap-0.5">
            {mcp.environments.map((env) => (
              <li key={env.id}>
                <CheckRow
                  depth={0}
                  label={env.name}
                  checked={config.allowed_env_ids.includes(env.id)}
                  onToggle={() => toggleEnv(env.id)}
                />
              </li>
            ))}
          </ul>
        )}
      </SettingsGroup>

      <SettingsGroup title={t.requests}>
        <div className="mb-1 flex items-center gap-1">
          <Button
            type="button"
            variant="ghost"
            size="xs"
            disabled={allRequestIds.length === 0}
            onClick={() => setIds(allRequestIds)}
          >
            {t.selectAll}
          </Button>
          <Button
            type="button"
            variant="ghost"
            size="xs"
            disabled={config.allowed_request_ids.length === 0}
            onClick={() => setIds([])}
          >
            {t.clear}
          </Button>
        </div>
        {tree.length === 0 ? (
          <p className="text-[11px] text-muted-foreground">{t.requestsEmpty}</p>
        ) : (
          <ul className="grid gap-1">
            {tree.map((collection) => (
              <CollectionAllow
                key={collection.id}
                collection={collection}
                allowed={allowed}
                onToggleIds={toggleIds}
              />
            ))}
          </ul>
        )}
      </SettingsGroup>

      <SettingsGroup title={t.limits}>
        <SettingsRow
          title={t.timeout}
          hint={t.timeoutHint}
          control={
            <NumberCommit
              label={t.timeout}
              suffix={t.seconds}
              min={1}
              max={300}
              value={config.default_timeout_ms / 1000}
              onCommit={(raw) => {
                const ms = timeoutMsFromSeconds(raw);
                if (ms === null) return;
                void mcp.updateConfig({ default_timeout_ms: ms });
              }}
            />
          }
        />
        <SettingsRow
          title={t.maxBody}
          hint={t.maxBodyHint}
          control={
            <NumberCommit
              label={t.maxBody}
              suffix={t.kib}
              min={1}
              max={4096}
              value={config.max_response_bytes / 1024}
              onCommit={(raw) => {
                const bytes = bytesFromKib(raw);
                if (bytes === null) return;
                void mcp.updateConfig({ max_response_bytes: bytes });
              }}
            />
          }
        />
        <div className="grid gap-1.5 py-2.5">
          <div className="text-[12.5px] text-foreground">{t.headers}</div>
          <div className="text-[11px] leading-snug text-muted-foreground">
            {t.headersHint}
          </div>
          <textarea
            aria-label={t.headers}
            value={headerText}
            placeholder={t.headersPlaceholder}
            rows={3}
            onChange={(e) => setHeaderText(e.target.value)}
            onFocus={() => setHeaderFocused(true)}
            onBlur={() => {
              setHeaderFocused(false);
              void mcp.updateConfig({
                extra_redacted_headers: parseRedactedHeaders(headerText),
              });
            }}
            className="min-h-16 w-full rounded-md border border-input bg-transparent px-3 py-2 font-mono text-xs outline-none focus-visible:border-ring focus-visible:ring-[3px] focus-visible:ring-ring/50"
          />
        </div>
      </SettingsGroup>

      <SettingsGroup title={t.connection}>
        <p className="text-[11px] leading-snug text-muted-foreground">
          {t.connectionHint}
        </p>
        {snippet ? (
          <pre
            aria-label={t.snippetLabel}
            className="overflow-auto rounded-md border border-border bg-muted/30 p-3 font-mono text-[11px] leading-relaxed text-foreground/90"
          >
            {snippet}
          </pre>
        ) : null}
        <div>
          <Button
            type="button"
            variant="outline"
            size="sm"
            disabled={!snippet}
            onClick={() => void copy()}
          >
            {copyState === "copied"
              ? t.copied
              : copyState === "failed"
                ? t.copyFailed
                : t.copy}
          </Button>
        </div>
      </SettingsGroup>
    </div>
  );
}

function CollectionAllow({
  collection,
  allowed,
  onToggleIds,
}: {
  collection: CollectionIpc;
  allowed: ReadonlySet<string>;
  onToggleIds: (ids: string[], turnOn: boolean) => void;
}) {
  const ids = requestIds(collection.items);
  const state = checkState(ids, allowed);
  return (
    <li>
      <CheckRow
        depth={0}
        label={collection.name}
        checked={state}
        disabled={ids.length === 0}
        onToggle={() => onToggleIds(ids, state !== true)}
      />
      <AllowTree
        items={collection.items}
        depth={1}
        allowed={allowed}
        onToggleIds={onToggleIds}
      />
    </li>
  );
}
