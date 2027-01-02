import { Plus, Trash2 } from "lucide-react";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Tooltip } from "@/components/ui/tooltip";
import { newId } from "@/lib/ids";
import { VarHighlightInput } from "@/features/vars/VarHighlightInput";
import type { ResolutionReportIpc } from "@/ipc/bindings";
import type { VarCandidate } from "@/features/vars/candidates";
import type { ResolveKey } from "@/features/workflow/resolveKey";
import { messages } from "@/lib/messages";
import { VAR_FIELD_FRAME, VAR_FIELD_METRICS } from "./varField";

const m = messages.catalog.overview.variables;

export interface VarRow {
  id: string;
  k: string;
  v: string;
}

interface VariablesBlockProps {
  rows: VarRow[];
  onChange: (nextRows: VarRow[]) => void;
  /** Optional per-row resolve preview; the caller bakes the ctx into the resolver. */
  resolveRow?: (value: string) => Promise<ResolutionReportIpc>;
  resolveKey?: ResolveKey;
  /** Variable candidates for `{{`-autocomplete inside the value field. */
  variables?: VarCandidate[];
}

export function VariablesBlock({ rows, onChange, resolveRow, resolveKey, variables }: VariablesBlockProps) {
  const add = () => onChange([...rows, { id: newId(), k: "", v: "" }]);

  const upd = (id: string, key: "k" | "v", val: string) =>
    onChange(rows.map((x) => (x.id === id ? { ...x, [key]: val } : x)));

  const del = (id: string) => onChange(rows.filter((x) => x.id !== id));

  if (rows.length === 0) {
    return (
      <div className="flex flex-col items-start gap-3">
        <div className="w-full rounded-md border border-dashed border-border/80 px-4 py-6 text-center">
          <p className="text-[12.5px] text-muted-foreground/70">{m.emptyTitle}</p>
          <p className="text-[11px] text-muted-foreground/55 mt-0.5">
            {m.emptyHintBefore} <span className="font-mono">{"{{name}}"}</span> {m.emptyHintAfter}
          </p>
        </div>
        <Button variant="outline" size="xs" className="gap-1.5" onClick={add}>
          <Plus size={12} /> {m.add}
        </Button>
      </div>
    );
  }

  return (
    <div className="flex flex-col gap-1.5">
      <div className="grid grid-cols-[1fr_1.4fr_28px] gap-2 px-1 pb-0.5">
        <span className="text-[10px] font-medium uppercase tracking-wide text-muted-foreground/55">
          {m.columnName}
        </span>
        <span className="text-[10px] font-medium uppercase tracking-wide text-muted-foreground/55">
          {m.columnValue}
        </span>
        <span />
      </div>
      {rows.map((row) => (
        <div key={row.id} className="group/var grid grid-cols-[1fr_1.4fr_28px] gap-x-2 gap-y-0.5 items-center">
          <Input
            value={row.k}
            onChange={(e) => upd(row.id, "k", e.target.value)}
            placeholder={m.namePlaceholder}
            className="h-8 font-mono text-[12.5px]"
          />
          <VarHighlightInput
            value={row.v}
            onChange={(v) => upd(row.id, "v", v)}
            resolver={resolveRow}
            resolveKey={resolveKey}
            placeholder={m.valuePlaceholder}
            ariaLabel={m.valueAria}
            metrics={VAR_FIELD_METRICS}
            variables={variables}
            className={VAR_FIELD_FRAME}
          />
          <Tooltip content={m.remove}>
            <button
              onClick={() => del(row.id)}
              aria-label={m.removeAria}
              className="h-7 w-7 inline-flex items-center justify-center rounded-md text-muted-foreground/55 hover:text-destructive hover:bg-destructive/10 opacity-0 group-hover/var:opacity-100 focus-visible:opacity-100 transition-[opacity,color,background-color]"
            >
              <Trash2 size={13} />
            </button>
          </Tooltip>
        </div>
      ))}
      <div className="pt-1">
        <Button
          variant="ghost"
          size="xs"
          className="gap-1.5 text-muted-foreground hover:text-foreground -ml-1.5"
          onClick={add}
        >
          <Plus size={12} /> {m.add}
        </Button>
      </div>
    </div>
  );
}
