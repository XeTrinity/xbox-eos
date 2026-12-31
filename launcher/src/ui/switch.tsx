import { Switch as Base } from "@base-ui/react/switch";

type Props = { name: string; on: boolean; onChange: (on: boolean) => void; disabled?: boolean };

export function Switch({ name, on, onChange, disabled }: Props) {
  return (
    <Base.Root
      aria-label={name}
      checked={on}
      onCheckedChange={(next) => onChange(next)}
      disabled={disabled}
      className="flex h-5 w-9 shrink-0 rounded-ui border border-strong bg-ground p-0.5 transition-colors duration-100 data-checked:border-accent data-checked:bg-accent data-disabled:pointer-events-none data-disabled:opacity-40"
    >
      <Base.Thumb className="size-3.5 rounded-[1px] bg-muted transition-[translate,background-color] duration-100 data-checked:translate-x-4 data-checked:bg-on-accent" />
    </Base.Root>
  );
}
