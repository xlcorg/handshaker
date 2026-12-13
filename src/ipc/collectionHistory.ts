import { commands, type IpcError, type RestoreSelectionIpc, type Result } from "./bindings";

async function unwrap<T>(result: Promise<Result<T, IpcError>>): Promise<T> {
  const value = await result;
  if (value.status === "error") throw value.error;
  return value.data;
}

export const collectionHistory = {
  list: (collectionId: string | null) => unwrap(commands.collectionVersions(collectionId)),
  save: (collectionId: string, label: string | null) => unwrap(commands.saveCollectionVersion(collectionId, label)),
  clear: (collectionId: string, versionIds: string[]) =>
    unwrap(commands.clearCollectionVersions(collectionId, versionIds)),
  preview: (selection: RestoreSelectionIpc) => unwrap(commands.previewCollectionRestore(selection)),
  restore: (selection: RestoreSelectionIpc, token: string) =>
    unwrap(commands.restoreCollectionVersion(selection, token)),
};
