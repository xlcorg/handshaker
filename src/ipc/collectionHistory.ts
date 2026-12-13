import { commands, type IpcError, type Result } from "./bindings";

async function unwrap<T>(result: Promise<Result<T, IpcError>>): Promise<T> {
  const value = await result;
  if (value.status === "error") throw value.error;
  return value.data;
}

export const collectionHistory = {
  list: () => unwrap(commands.collectionVersions()),
  save: (label: string | null) => unwrap(commands.saveCollectionVersion(label)),
  clear: (versionIds: string[]) => unwrap(commands.clearCollectionVersions(versionIds)),
  preview: (versionId: string) => unwrap(commands.previewCollectionRestore(versionId)),
  restore: (versionId: string, token: string) => unwrap(commands.restoreCollectionVersion(versionId, token)),
};
