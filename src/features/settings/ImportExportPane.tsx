import { Download, Upload } from "lucide-react";
import { Button } from "@/components/ui/button";
import { SettingsGroup, SettingsRow } from "./SettingsDialog";
import { exportBundle } from "@/features/catalog/transfer";
import { useImportFlow } from "@/features/catalog/useImportFlow";
import { ImportSummaryDialog } from "@/features/catalog/ImportSummaryDialog";
import { messages } from "@/lib/messages";

export function ImportExportPane() {
  const importFlow = useImportFlow();
  const labels = messages.catalog.sidebar;
  const copy = messages.settings.importExport;
  return (
    <SettingsGroup title={messages.settings.sections.importExport}>
      <SettingsRow
        title={labels.export}
        hint={copy.exportHint}
        control={
          <Button
            variant="outline"
            size="xs"
            onClick={() => void exportBundle(null, messages.catalog.transfer.exportFileName)}
          >
            <Download />
            {labels.export}
          </Button>
        }
      />
      <SettingsRow
        title={labels.import}
        hint={copy.importHint}
        control={
          <Button
            variant="outline"
            size="xs"
            disabled={importFlow.busy}
            onClick={() => void importFlow.start()}
          >
            <Upload />
            {labels.import}
          </Button>
        }
      />
      <ImportSummaryDialog
        open={importFlow.pending !== null}
        summary={importFlow.pending?.summary ?? null}
        onConfirm={() => void importFlow.confirm()}
        onCancel={importFlow.cancel}
      />
    </SettingsGroup>
  );
}
