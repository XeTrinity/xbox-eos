import { Toggle } from "@base-ui/react/toggle";
import { ToggleGroup } from "@base-ui/react/toggle-group";
import clsx from "clsx";
import type { LucideIcon } from "lucide-react";

type Props<T extends string> = {
  name: string;
  /** Null if none of them is chosen. */
  value: T | null;
  options: { value: T; name: string; icon?: LucideIcon }[];
  onChange: (value: T) => void;
  disabled?: boolean;
};

/** One of a few, each an icon or else its name. */
export function Choice<T extends string>({ name, value, options, onChange, disabled }: Props<T>) {
  return (
    <ToggleGroup
      aria-label={name}
      value={value === null ? [] : [value]}
      // Empty when the chosen one is pressed again.
      onValueChange={([next]) => next && onChange(next)}
      disabled={disabled}
      className="flex h-8 shrink-0 rounded-ui border border-line p-0.5 data-disabled:pointer-events-none data-disabled:opacity-40"
    >
      {options.map(({ value, name, icon: Icon }) => (
        <Toggle
          key={value}
          value={value}
          aria-label={name}
          title={Icon && name}
          className={clsx(
            "flex items-center justify-center rounded-ui text-[13px] text-muted hover:text-ink data-pressed:bg-raised",
            Icon ? "w-7 data-pressed:text-accent" : "px-2.5 data-pressed:text-ink",
          )}
        >
          {Icon ? <Icon className="size-3.5" /> : name}
        </Toggle>
      ))}
    </ToggleGroup>
  );
}
