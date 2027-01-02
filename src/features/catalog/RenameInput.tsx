import { useState } from "react";

import { Input } from "@/components/ui/input";

export interface RenameInputProps {
  initial: string;
  /** `base` is the value shown when the input opened. */
  onCommit: (name: string, base: string) => void;
  onCancel: () => void;
}

/** Inline rename field: autofocus+select, Enter/blur = commit (trimmed, non-empty, changed),
 *  Esc = cancel. Clicks are stopped so they don't bubble to the row's open handler. */
export function RenameInput({ initial, onCommit, onCancel }: RenameInputProps) {
  // `initial` follows other writers while the input is open.
  const [base] = useState(initial);
  const [value, setValue] = useState(base);

  const commit = () => {
    const v = value.trim();
    if (v && v !== base) onCommit(v, base);
    else onCancel();
  };

  return (
    <Input
      autoFocus
      value={value}
      aria-label="rename-input"
      onFocus={(e) => e.currentTarget.select()}
      onChange={(e) => setValue(e.target.value)}
      onBlur={commit}
      onClick={(e) => e.stopPropagation()}
      onDoubleClick={(e) => e.stopPropagation()}
      onKeyDown={(e) => {
        if (e.key === "Enter") {
          e.preventDefault();
          commit();
        } else if (e.key === "Escape") {
          e.preventDefault();
          onCancel();
        }
      }}
      className="h-4 min-w-0 flex-1 rounded-none border-0 bg-transparent px-0 py-0 text-xs leading-4 shadow-none focus-visible:ring-0 md:text-xs"
    />
  );
}
