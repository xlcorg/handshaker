import { useEffect, useRef, useState } from "react";
import { Plus, Pencil } from "lucide-react";
import { Button } from "@/components/ui/button";
import { Tooltip } from "@/components/ui/tooltip";
import { compactFocusRing } from "@/lib/focusRing";
import { messages } from "@/lib/messages";

const m = messages.catalog.overview.description;

interface DescriptionBlockProps {
  text: string | null;
  /** `base` is the text shown when the input opened. */
  onChange: (newText: string, base: string | null) => void;
}

export function DescriptionBlock({ text, onChange }: DescriptionBlockProps) {
  const [input, setInput] = useState<{ base: string | null; text: string } | null>(null);
  const editing = input !== null;
  const start = () => setInput({ base: text, text: text ?? "" });
  const cancel = () => setInput(null);
  const ref = useRef<HTMLTextAreaElement>(null);

  useEffect(() => {
    if (editing && ref.current) ref.current.focus();
  }, [editing]);

  if (input) {
    return (
      <div className="flex flex-col gap-2">
        <textarea
          ref={ref}
          value={input.text}
          onChange={(e) => setInput({ ...input, text: e.target.value })}
          onKeyDown={(e) => {
            if (e.key === "Escape") cancel();
          }}
          placeholder={m.placeholder}
          className="w-full min-h-[104px] rounded-md border border-input bg-background px-3 py-2 text-[12.5px] leading-relaxed resize-y focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring placeholder:text-muted-foreground/55"
        />
        <div className="flex items-center gap-2">
          <Button
            size="xs"
            onClick={() => {
              onChange(input.text, input.base);
              setInput(null);
            }}
          >
            {m.save}
          </Button>
          <Button variant="ghost" size="xs" onClick={cancel}>
            {m.cancel}
          </Button>
          <span className="ml-auto text-[10px] text-muted-foreground/55">{m.cancelHint}</span>
        </div>
      </div>
    );
  }

  if (!text) {
    return (
      <button
        onClick={start}
        className={`w-full rounded-md border border-dashed border-border/80 px-4 py-5 text-left hover:border-border hover:bg-accent/30 transition-colors group/desc ${compactFocusRing}`}
      >
        <span className="inline-flex items-center gap-1.5 text-[12.5px] text-muted-foreground/70 group-hover/desc:text-foreground/80">
          <Plus size={12} /> {m.add}
        </span>
        <p className="text-[11px] text-muted-foreground/55 mt-0.5">
          {m.emptyHint}
        </p>
      </button>
    );
  }

  return (
    <div className="group/desc relative">
      <p className="text-[12.5px] text-foreground/80 leading-relaxed whitespace-pre-wrap text-pretty pr-8">
        {text}
      </p>
      <Tooltip content={m.edit}>
        <button
          onClick={start}
          aria-label={m.edit}
          className={`absolute top-0 right-0 h-6 w-6 inline-flex items-center justify-center rounded text-muted-foreground/55 hover:text-foreground hover:bg-accent opacity-0 group-hover/desc:opacity-100 focus-visible:opacity-100 transition-[opacity,color,background-color] ${compactFocusRing}`}
        >
          <Pencil size={12} />
        </button>
      </Tooltip>
    </div>
  );
}
