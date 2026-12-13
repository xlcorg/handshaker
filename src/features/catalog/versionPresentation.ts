import type { CollectionVersionIpc } from "@/ipc/bindings";
import { messages } from "@/lib/messages";

const m = messages.catalog.versions;
type Version = CollectionVersionIpc;

export function isCopy(version: Version) {
  return version.kind === "agent" || version.kind === "legacy";
}

export function versionTitle({ kind, label, reason, counts }: Version) {
  if (kind === "manual") return label || m.manual;
  if (kind === "agent") return m.agentCopy;
  if (kind === "legacy") return m.legacy;
  if (kind === "baseline") return m.baseline;
  if (reason === "restore") return m.recovered;
  if (reason === "import") return m.imported;
  if (reason === "transfer" || reason === "move_items_between_collections") return m.transferred;
  if (reason === "create_collection" || counts.roots_added) return m.created;
  if (reason === "delete_collection" || counts.roots_removed) return m.removed;
  if (counts.removed || reason === "delete_entries" || reason === "delete_collection_entries") return m.deletedItems;
  if (counts.moved) return m.movedItems;
  if (counts.added) return m.addedItems;
  return m.automatic;
}

/** Keep all continuations visible. Only direct children of a fork need to identify the shared parent. */
export function branchContext(versions: Version[]) {
  const byId = new Map(versions.map((v) => [v.id, v]));
  const childCounts = new Map<string, number>();
  for (const { parent_id } of versions) {
    if (parent_id) childCounts.set(parent_id, (childCounts.get(parent_id) ?? 0) + 1);
  }
  const current = versions.find((v) => v.current);
  const ancestors = new Set<string>();
  for (let v = current; v && !ancestors.has(v.id); v = byId.get(v.parent_id ?? "")) ancestors.add(v.id);

  return (version: Version) => {
    if (isCopy(version)) return { fork: null, branch: "" };
    const parent = byId.get(version.parent_id ?? "");
    const fork = parent && (childCounts.get(parent.id) ?? 0) > 1 ? parent : null;
    let branch = "";
    if (current && !ancestors.has(version.id)) {
      const seen = new Set<string>();
      let v: Version | undefined = version;
      while (v && !ancestors.has(v.id) && !seen.has(v.id)) {
        seen.add(v.id);
        v = byId.get(v.parent_id ?? "");
      }
      if (v) branch = v.current ? m.later : m.other;
    }
    return { fork, branch };
  };
}

const timeFormat = new Intl.DateTimeFormat(undefined, { dateStyle: "medium", timeStyle: "medium" });

export function timestamp(ms: number) {
  return Number.isNaN(new Date(ms).getTime()) ? m.unknownDate : timeFormat.format(ms);
}

/** Duplicate display names must still identify different restore targets. */
export function displayNames(items: readonly { id: string; name: string }[]) {
  const seen = new Set<string>();
  const repeated = new Set<string>();
  for (const { name } of items) {
    if (seen.has(name)) repeated.add(name);
    seen.add(name);
  }
  return items.map(({ name, id }) => (repeated.has(name) ? `${name} · ${id.slice(-8)}` : name));
}

export function changeLabel(kind: string) {
  return m.changes[kind as keyof typeof m.changes] ?? m.changes.changed;
}

export function summary(counts: CollectionVersionIpc["counts"]) {
  return Object.keys(m.changes)
    .filter((kind) => (counts[kind] ?? 0) > 0)
    .map((kind) => `${changeLabel(kind)} ${counts[kind]}`)
    .join(" · ");
}

export function historyError(error: unknown, fallback: string) {
  if (typeof error === "object" && error && "message" in error && typeof error.message === "string")
    return error.message || fallback;
  return fallback;
}
