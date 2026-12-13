import { ChevronDown } from "lucide-react";
import { useState } from "react";
import { Checkbox } from "@/components/ui/checkbox";
import { Switch } from "@/components/ui/switch";
import { messages } from "@/lib/messages";
import type { CatalogPermissionsIpc, CollectionIpc } from "@/ipc/bindings";

const t = messages.settings.mcp.catalog;
const keys = [
  "outline",
  "details",
  "organize",
  "edit",
  "transfer",
  "delete",
] as const;
type Right = (typeof keys)[number];

const needs: Record<Right, Right[]> = {
  outline: [],
  details: ["outline"],
  organize: ["outline"],
  edit: ["outline", "details"],
  transfer: ["outline", "details", "edit"],
  delete: ["outline"],
};

function toggle(list: string[], key: Right): string[] {
  const chosen = new Set(list);
  if (chosen.has(key)) {
    chosen.delete(key);
    for (const other of keys) {
      if (needs[other].includes(key)) chosen.delete(other);
    }
  } else {
    chosen.add(key);
    for (const other of needs[key]) chosen.add(other);
  }
  return [...chosen];
}

export function CatalogPermissions({
  access,
  tree,
  save,
}: {
  access: CatalogPermissionsIpc;
  tree: CollectionIpc[];
  save: (value: CatalogPermissionsIpc) => void;
}) {
  const [selected, setSelected] = useState("");
  const collection = tree.find((c) => c.id === selected);
  const rights = collection ? (access.roots[selected] ?? []) : access.new_roots;
  const shared = access.shared[selected] ?? [];
  const change = (right: Right) => {
    const next = toggle(rights, right);
    if (collection)
      save({ ...access, roots: { ...access.roots, [selected]: next } });
    else save({ ...access, new_roots: next });
  };
  return (
    <section
      className="grid gap-3 border-b border-border/60 pb-4"
      aria-label={t.title}
    >
      <div className="flex items-start justify-between gap-4">
        <div>
          <h3 className="text-xs font-semibold">{t.title}</h3>
          <p className="mt-1 text-[11px] leading-snug text-muted-foreground">
            {t.hint}
          </p>
        </div>
      </div>
      <label className="flex items-center justify-between gap-3 text-xs">
        {t.create}
        <Switch
          aria-label={t.create}
          checked={access.create}
          onCheckedChange={(create) => save({ ...access, create })}
        />
      </label>
      <div className="relative">
        <select
          aria-label={t.scope}
          value={collection?.id ?? ""}
          onChange={(event) => setSelected(event.target.value)}
          className="w-full appearance-none rounded-md border border-border bg-background py-1.5 pl-2 pr-7 text-xs text-foreground"
        >
          <option value="">{t.defaults}</option>
          {tree.map((c) => (
            <option key={c.id} value={c.id}>
              {c.name} · {c.id.slice(-6)}
            </option>
          ))}
        </select>
        <ChevronDown
          aria-hidden
          className="pointer-events-none absolute top-1/2 right-2 size-3.5 -translate-y-1/2 text-muted-foreground"
        />
      </div>
      <div className="grid grid-cols-2 gap-2">
        {keys.map((key) =>
          !collection && key === "delete" ? null : (
            <label key={key} className="flex items-center gap-2 text-xs">
              <Checkbox
                aria-label={t[key]}
                checked={rights.includes(key)}
                onCheckedChange={() => change(key)}
              />
              {t[key]}
            </label>
          ),
        )}
      </div>
      {collection &&
        rights.includes("details") &&
        Object.keys(collection.variables).length > 0 && (
          <details className="text-xs">
            <summary className="cursor-pointer text-muted-foreground">
              {t.variables}
            </summary>
            <p className="my-2 text-[11px] text-muted-foreground">
              {t.variablesHint}
            </p>
            {Object.keys(collection.variables).map((name) => (
              <label key={name} className="flex items-center gap-2 py-1">
                <Checkbox
                  checked={shared.includes(name)}
                  onCheckedChange={(checked) => {
                    const list = checked
                      ? [...shared, name]
                      : shared.filter((key) => key !== name);
                    save({
                      ...access,
                      shared: { ...access.shared, [selected]: list },
                    });
                  }}
                />
                {name}
              </label>
            ))}
          </details>
        )}
    </section>
  );
}
