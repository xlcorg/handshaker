import { useSyncExternalStore } from "react";
import { X } from "lucide-react";
import { Button } from "@/components/ui/button";
import { messages } from "@/lib/messages";
import { catalogEdits } from "./catalogEdits";

const m = messages.catalog.edits;

/** App-wide save problems. Each stays until the user dismisses or reloads it, even after
 *  its editor closed. It remains clickable while a dialog blocks the rest of the page. */
export function CatalogNotices() {
  const notices = useSyncExternalStore(
    catalogEdits.subscribe,
    catalogEdits.notices,
  );
  return (
    <div
      aria-live="assertive"
      className="pointer-events-none fixed inset-x-0 top-12 z-[100] mx-auto flex max-h-[50vh] w-full max-w-lg flex-col gap-2 overflow-y-auto px-4"
    >
      {notices.map((notice) => (
        <div
          key={notice.key}
          role="alert"
          data-testid="catalog-notice"
          className="pointer-events-auto flex items-start gap-3 rounded-md border border-warn/40 bg-popover px-3 py-2 text-[12.5px] text-popover-foreground shadow-lg"
        >
          <p className="min-w-0 flex-1 break-words">{notice.text}</p>
          {notice.reload && (
            <Button
              size="xs"
              variant="outline"
              onClick={() => void catalogEdits.reload([notice.key])}
            >
              {m.reload}
            </Button>
          )}
          <Button
            size="icon-sm"
            variant="ghost"
            aria-label={m.dismiss}
            onClick={() => catalogEdits.dismiss(notice.key)}
          >
            <X size={14} />
          </Button>
        </div>
      ))}
    </div>
  );
}
