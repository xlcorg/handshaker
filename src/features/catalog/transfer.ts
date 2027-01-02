import { save, open } from "@tauri-apps/plugin-dialog";
import { toast } from "sonner";
import { ipc, type ImportResultIpc, type ImportSummaryIpc, type IpcError } from "@/ipc/client";
import { messages } from "@/lib/messages";
import { bumpEnvRevision } from "@/features/envs/envRevision";
import { catalogEdits } from "./catalogEdits";

const copy = messages.catalog.transfer;

function importError(error: unknown): string {
  const err = error as IpcError | null;
  switch (err?.type) {
    case "Import":
      return copy.importProblem(err.problem);
    case "ImportChanged":
      return copy.importChanged;
    case "EnvironmentImportConflict":
      return copy.environmentConflict;
    case "Persistence":
      return copy.saveFailed;
    default:
      return copy.importFailed;
  }
}

/** Export one collection (or everything when `collectionId` is null) to a chosen file. */
export async function exportBundle(collectionId: string | null, defaultName: string): Promise<void> {
  let path: string | null;
  try {
    path = await save({
      defaultPath: defaultName,
      filters: [{ name: copy.exportFilter, extensions: ["json"] }],
    });
  } catch {
    toast.error(copy.fileDialogFailed);
    return;
  }
  if (!path) return; // cancelled
  try {
    await ipc.bundleExport(path, collectionId);
    toast.success(copy.exported);
  } catch (error) {
    const err = error as IpcError | null;
    toast.error(err?.type === "InvalidTarget" ? copy.exportMissing : copy.exportFailed);
  }
}

export interface PendingImport {
  paths: string[];
  summary: ImportSummaryIpc;
}

/** Inspect one selection without applying it. Returns null on cancellation or error. */
export async function pickAndInspectImport(): Promise<PendingImport | null> {
  let picked: string | string[] | null;
  try {
    picked = await open({
      directory: false,
      multiple: true,
      filters: [{ name: copy.importFilter, extensions: ["json", "zip"] }],
    });
  } catch {
    toast.error(copy.fileDialogFailed);
    return null;
  }
  if (!picked?.length) return null;
  const paths = Array.isArray(picked) ? picked : [picked];
  try {
    const summary = await ipc.bundleImportInspect(paths);
    return { paths, summary };
  } catch (e) {
    toast.error(importError(e));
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
    if (!catalogEdits.handleRecovery(e)) toast.error(importError(e));
    return null;
  }
}
