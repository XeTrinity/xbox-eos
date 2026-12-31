import { Select as Base } from "@base-ui/react/select";
import { Check, ChevronDown } from "lucide-react";

type Props<T extends string | number> = {
  name: string;
  /** Null if none of them is chosen. */
  value: T | null;
  options: { value: T; name: string }[];
  onChange: (value: T) => void;
  disabled?: boolean;
};

/** One of many, by its name. */
export function Select<T extends string | number>({ name, value, options, onChange, disabled }: Props<T>) {
  const items = options.map((o) => ({ value: o.value, label: o.name }));
  return (
    <Base.Root items={items} value={value} onValueChange={(next) => next !== null && onChange(next)} disabled={disabled} modal={false}>
      <Base.Trigger
        aria-label={name}
        className="flex h-8 w-60 shrink-0 items-center gap-2 rounded-ui border border-line bg-ground px-2.5 text-left text-[13px] hover:bg-raised data-disabled:pointer-events-none data-disabled:opacity-40"
      >
        <Base.Value placeholder="Not chosen yet" className="min-w-0 flex-1 truncate data-placeholder:text-muted" />
        <ChevronDown className="size-3.5 shrink-0 text-muted" />
      </Base.Trigger>
      <Base.Portal>
        <Base.Positioner alignItemWithTrigger={false} align="end" sideOffset={4} className="outline-none">
          <Base.Popup className="max-h-[min(320px,var(--available-height))] w-(--anchor-width) overflow-y-auto rounded-ui border border-line bg-panel p-1 outline-none">
            {items.map((i) => (
              <Base.Item
                key={i.value}
                value={i.value}
                className="flex h-8 items-center gap-2 rounded-ui px-2 text-[13px] outline-none data-highlighted:bg-raised"
              >
                <Base.ItemText className="min-w-0 flex-1 truncate">{i.label}</Base.ItemText>
                <Base.ItemIndicator>
                  <Check className="size-3.5 text-accent" />
                </Base.ItemIndicator>
              </Base.Item>
            ))}
          </Base.Popup>
        </Base.Positioner>
      </Base.Portal>
    </Base.Root>
  );
}
