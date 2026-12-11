import { useState } from "react";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogTitle,
} from "@/components/ui/dialog";
import { AppearancePane } from "./AppearancePane";
import { NetworkPane } from "./NetworkPane";
import { KeyboardPane } from "./KeyboardPane";
import { AboutPane } from "./AboutPane";
import { ImportExportPane } from "./ImportExportPane";
import { HistoryPane } from "./HistoryPane";
import { McpPane } from "./McpPane";
import { messages } from "@/lib/messages";
import { cn } from "@/lib/cn";

export type SettingsSection =
  | "appearance"
  | "history"
  | "network"
  | "mcp"
  | "keyboard"
  | "import-export"
  | "about";

const s = messages.settings;

const SECTIONS: Array<[SettingsSection, string]> = [
  ["appearance", s.sections.appearance],
  ["history", s.sections.history],
  ["network", s.sections.network],
  ["mcp", s.sections.mcp],
  ["keyboard", s.sections.keyboard],
  ["import-export", s.sections.importExport],
  ["about", s.sections.about],
];

export interface SettingsDialogProps {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  section?: SettingsSection;
  onSectionChange?: (section: SettingsSection) => void;
}

export function SettingsDialog({
  open,
  onOpenChange,
  section: sectionProp,
  onSectionChange,
}: SettingsDialogProps) {
  const [uncontrolled, setUncontrolled] =
    useState<SettingsSection>("appearance");
  const section = sectionProp ?? uncontrolled;
  const setSection = (next: SettingsSection) => {
    onSectionChange?.(next);
    if (sectionProp === undefined) setUncontrolled(next);
  };
  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent
        showCloseButton={false}
        className="max-w-3xl p-0 overflow-hidden sm:max-w-3xl"
      >
        <div className="border-b border-border px-6 py-4">
          <DialogTitle className="tracking-tight">{s.title}</DialogTitle>
          <DialogDescription className="mt-1.5">{s.subtitle}</DialogDescription>
        </div>
        <div className="grid grid-cols-[180px_1fr] h-[700px] max-h-[calc(100vh-20px)]">
          <div className="border-r border-border p-2 flex flex-col gap-0.5 bg-muted/20 overflow-auto scroll-thin">
            {SECTIONS.map(([k, l]) => (
              <button
                type="button"
                key={k}
                onClick={() => setSection(k)}
                className={cn(
                  "h-8 px-2.5 rounded-md text-left text-xs transition-colors",
                  section === k
                    ? "bg-accent text-foreground"
                    : "text-muted-foreground hover:bg-accent/60 hover:text-foreground",
                )}
              >
                {l}
              </button>
            ))}
          </div>
          <div className="p-5 overflow-auto scroll-thin flex flex-col gap-5">
            {section === "appearance" && <AppearancePane />}
            {section === "history" && <HistoryPane />}
            {section === "network" && <NetworkPane />}
            {section === "mcp" && <McpPane />}
            {section === "keyboard" && <KeyboardPane />}
            {section === "import-export" && <ImportExportPane />}
            {section === "about" && <AboutPane />}
          </div>
        </div>
      </DialogContent>
    </Dialog>
  );
}

export function SettingsGroup({
  title,
  children,
}: {
  title: string;
  children: React.ReactNode;
}) {
  return (
    <div className="grid gap-2.5">
      <h3 className="text-xs font-semibold text-foreground/85 tracking-wide">
        {title}
      </h3>
      {children}
    </div>
  );
}

export function SettingsRow({
  title,
  hint,
  control,
}: {
  title: string;
  hint?: React.ReactNode;
  control: React.ReactNode;
}) {
  return (
    <div className="flex items-center justify-between gap-4 py-2.5 border-b border-border/60 last:border-0">
      <div className="grid gap-0.5">
        <div className="text-[12.5px] text-foreground">{title}</div>
        {hint && (
          <div className="text-[11px] text-muted-foreground leading-snug">
            {hint}
          </div>
        )}
      </div>
      <div className="flex-none">{control}</div>
    </div>
  );
}
