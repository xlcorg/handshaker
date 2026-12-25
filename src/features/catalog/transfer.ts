import { save, open } from "@tauri-apps/plugin-dialog";
import { toast } from "sonner";
import { ipc } from "@/ipc/client";
import { messages } from "@/lib/messages";
import { bumpEnvRevision } from "@/features/envs/envRevision";
import type { ImportSummaryIpc, ImportResultIpc } from "@/ipc/bindings";

const copy = messages.catalog.transfer;

function errMsg(e: unknown): string {
  const t = e as { message?: string; type?: string };
  return t?.message ?? t?.type ?? copy.failed;
}

/** Export one collection (or everything when `collectionId` is null) to a chosen file. */
export async function exportBundle(collectionId: string | null, defaultName: string): Promise<void> {
  let path: string | null;
  try {
    path = await save({
      defaultPath: defaultName,
      filters: [{ name: copy.exportFilter, extensions: ["json"] }],
    });
  } catch (e) {
    toast.error(errMsg(e));
    return;
  }
  if (!path) return; // cancelled
  try {
    await ipc.bundleExport(path, collectionId);
    toast.success(copy.exported);
  } catch (e) {
    toast.error(errMsg(e));
  }
}

export interface PendingImport {
  paths: string[];
  summary: ImportSummaryIpc;
}

/** Inspect one selection without applying it. Returns null on cancellation or error. */
export async function pickAndInspectImport(): Promise<PendingImport | null> {
  try {
    const picked = await open({
      directory: false,
      multiple: true,
      filters: [{ name: copy.importFilter, extensions: ["json", "zip"] }],
    });
    if (!picked?.length) return null;
    const paths = Array.isArray(picked) ? picked : [picked];
    const summary = await ipc.bundleImportInspect(paths);
    return { paths, summary };
  } catch (e) {
    toast.error(errMsg(e));
    return null;
  }
}

/** Apply a previously-inspected import (merge). Bumps env revision; the caller reloads collections. */
export async function applyImport(paths: string[], fingerprint: string): Promise<ImportResultIpc | null> {
  try {
    const result = await ipc.bundleImportApply(paths, fingerprint);
    bumpEnvRevision();
    const added = result.collections_added + result.environments_added;
    const updated = result.collections_updated + result.environments_updated;
    toast.success(copy.imported(added, updated));
    return result;
  } catch (e) {
    toast.error(errMsg(e));
    return null;
  }
}
