import { useState, useSyncExternalStore } from "react";
import { toast } from "sonner";
import { messages } from "@/lib/messages";
import { useCatalog } from "./CatalogProvider";
import { applyImport, pickAndInspectImport, type PendingImport } from "./transfer";

// Both entry points stay locked through the catalog reload, even after the
// confirmation dialog closes or the Settings pane unmounts.
let busy = false;
const listeners = new Set<() => void>();

function setBusy(next: boolean) {
  busy = next;
  for (const listener of listeners) listener();
}

async function runImportStep(label: string, work: () => Promise<void>) {
  if (busy) return;
  setBusy(true);
  let progress: string | number | undefined;
  const timer = setTimeout(() => {
    progress = toast.loading(label);
  }, 350);
  try {
    await work();
  } finally {
    clearTimeout(timer);
    if (progress !== undefined) toast.dismiss(progress);
    setBusy(false);
  }
}

export function useImportFlow() {
  const cat = useCatalog();
  const [pending, setPending] = useState<PendingImport | null>(null);
  const isBusy = useSyncExternalStore(
    (listener) => {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
    () => busy,
  );

  const start = () =>
    runImportStep(messages.catalog.transfer.preparing, async () => {
      setPending(await pickAndInspectImport());
    });

  const confirm = () =>
    runImportStep(messages.catalog.transfer.importing, async () => {
      if (!pending) return;
      setPending(null);
      const result = await applyImport(pending.paths, pending.summary.fingerprint);
      if (result) await cat.reload();
    });

  return { busy: isBusy, pending, start, confirm, cancel: () => setPending(null) };
}
