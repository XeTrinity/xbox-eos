import { Toggle } from "@base-ui/react/toggle";
import { ToggleGroup } from "@base-ui/react/toggle-group";
import type { LucideIcon } from "lucide-react";

type Props<T extends string> = {
  name: string;
  value: T;
  options: { value: T; name: string; icon: LucideIcon }[];
  onChange: (value: T) => void;
};

/** One of a few, each an icon. */
export function Choice<T extends string>({ name, value, options, onChange }: Props<T>) {
  return (
    <ToggleGroup
      aria-label={name}
      value={[value]}
      // Empty when the chosen one is pressed again.
      onValueChange={([next]) => next && onChange(next)}
      className="flex h-8 shrink-0 rounded-ui border border-line p-0.5"
    >
      {options.map(({ value, name, icon: Icon }) => (
        <Toggle
          key={value}
          value={value}
          aria-label={name}
          title={name}
          className="flex w-7 items-center justify-center rounded-ui text-muted hover:text-ink data-pressed:bg-raised data-pressed:text-accent"
        >
          <Icon className="size-3.5" />
        </Toggle>
      ))}
    </ToggleGroup>
  );
}
