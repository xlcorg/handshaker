import { useEffect, useRef, useState } from "react";
import { Pencil, Check, X } from "lucide-react";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Tooltip } from "@/components/ui/tooltip";
import { messages } from "@/lib/messages";

const m = messages.catalog.overview.name;

interface CollectionTitleProps {
  name: string;
  /** `base` is the name shown when the input opened. */
  onRename: (newName: string, base: string) => void;
}

export function CollectionTitle({ name, onRename }: CollectionTitleProps) {
  const [input, setInput] = useState<{ base: string; text: string } | null>(null);
  const editing = input !== null;
  const ref = useRef<HTMLInputElement>(null);

  useEffect(() => {
    if (editing && ref.current) {
      ref.current.focus();
      ref.current.select();
    }
  }, [editing]);

  const cancel = () => setInput(null);

  if (input) {
    const commit = () => {
      onRename(input.text.trim() || input.base, input.base);
      setInput(null);
    };
    return (
      <div className="flex items-center gap-1.5 min-w-0">
        <Input
          ref={ref}
          value={input.text}
          onChange={(e) => setInput({ ...input, text: e.target.value })}
          onKeyDown={(e) => {
            if (e.key === "Enter") commit();
            if (e.key === "Escape") cancel();
          }}
          className="h-7 text-[14px] font-semibold w-[260px] px-2"
        />
        <Tooltip content={m.saveHint}>
          <Button size="icon-sm" className="h-7 w-7" onClick={commit}>
            <Check size={14} />
          </Button>
        </Tooltip>
        <Tooltip content={m.cancelHint}>
          <Button variant="ghost" size="icon-sm" className="h-7 w-7" onClick={cancel}>
            <X size={14} />
          </Button>
        </Tooltip>
      </div>
    );
  }

  return (
    <button
      onClick={() => setInput({ base: name, text: name })}
      className="group/title inline-flex items-center gap-1.5 min-w-0 rounded px-1 -ml-1 h-7 hover:bg-accent/50 transition-colors"
    >
      <span className="text-[14px] font-semibold tracking-tight truncate">{name}</span>
      <Pencil
        size={12}
        className="flex-none text-muted-foreground/0 group-hover/title:text-muted-foreground/70 transition-colors"
      />
    </button>
  );
}
