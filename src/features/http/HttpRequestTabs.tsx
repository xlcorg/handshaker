import { useState } from "react";
import type { HttpTemplateIpc, ResolutionReportIpc } from "@/ipc/bindings";
import { UnderlineTabs } from "@/components/ui/underline-tabs";
import { flushDraft } from "@/features/catalog/draftAutosave";
import { MetadataEditor } from "@/features/workflow/MetadataEditor";
import type { VarCandidate } from "@/features/vars/candidates";
import type { ResolveKey } from "@/features/workflow/resolveKey";
import { messages } from "@/lib/messages";
import { RequestMcpSettings } from "@/features/mcp/RequestMcpSettings";
import { HttpAuthTab, type HttpAuthCollection } from "./HttpAuthTab";
import { HttpBodyEditor } from "./HttpBodyEditor";

type Tab = "params" | "headers" | "body" | "auth" | "settings";

export interface HttpRequestTabsProps {
  /** Changes when the draft or its replaced content has to refill the edit buffers. */
  seedKey: string;
  template: HttpTemplateIpc;
  collection: HttpAuthCollection | null;
  onChange: (patch: Partial<HttpTemplateIpc>) => void;
  onSubmit?: () => void;
  varCandidates?: VarCandidate[];
  resolver?: (t: string) => Promise<ResolutionReportIpc>;
  resolveKey?: ResolveKey;
  /** Saved request id, when this draft is bound to a collection item. */
  requestId?: string | null;
}

export function HttpRequestTabs({
  seedKey,
  template,
  collection,
  onChange,
  onSubmit,
  varCandidates,
  resolver,
  resolveKey,
  requestId = null,
}: HttpRequestTabsProps) {
  const [tab, setTab] = useState<Tab>("params");
  const t = messages.http.tabs;
  const rowsEditor = (key: "query" | "headers") => (
    <div className="h-full overflow-auto">
      <MetadataEditor
        rows={template[key]}
        onChange={(rows) => onChange({ [key]: rows })}
        variables={varCandidates}
        resolver={resolver}
        resolveKey={resolveKey}
      />
    </div>
  );
  return (
    <div className="flex h-full flex-col">
      <div className="flex h-10 flex-none items-center border-b border-border px-3.5">
        <UnderlineTabs<Tab>
          value={tab}
          onChange={(next) => {
            if (next !== tab) flushDraft();
            setTab(next);
          }}
          items={[
            { value: "params", label: t.params },
            { value: "headers", label: t.headers },
            { value: "body", label: t.body },
            { value: "auth", label: t.auth },
            { value: "settings", label: messages.settings.mcp.tab },
          ]}
        />
      </div>
      <div className="min-h-0 flex-1 overflow-hidden">
        {tab === "params" && rowsEditor("query")}
        {tab === "headers" && rowsEditor("headers")}
        {tab === "body" && (
          <HttpBodyEditor
            seedKey={seedKey}
            body={template.body}
            onChange={(body) => onChange({ body })}
            onSubmit={onSubmit}
            varCandidates={varCandidates}
            resolver={resolver}
            resolveKey={resolveKey}
          />
        )}
        {tab === "auth" && (
          <div className="h-full overflow-auto">
            <HttpAuthTab
              seedKey={seedKey}
              auth={template.auth}
              collection={collection}
              onChange={(auth) => onChange({ auth })}
              resolver={resolver}
              resolveKey={resolveKey}
              variables={varCandidates}
            />
          </div>
        )}
        {tab === "settings" && <RequestMcpSettings requestId={requestId} />}
      </div>
    </div>
  );
}
