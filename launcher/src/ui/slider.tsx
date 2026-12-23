import { Slider as Base } from "@base-ui/react/slider";

type Props = {
  name: string;
  /** From 0 to 1. */
  value: number;
  onChange: (value: number) => void;
  /** Once the user has let go. */
  onSettle: (value: number) => void;
  disabled?: boolean;
};

export function Slider({ name, value, onChange, onSettle, disabled }: Props) {
  return (
    <Base.Root
      value={value}
      min={0}
      max={1}
      step={0.01}
      disabled={disabled}
      onValueChange={(v) => onChange(v)}
      onValueCommitted={(v) => onSettle(v)}
      className="data-disabled:opacity-40"
    >
      <Base.Control className="flex w-44 touch-none items-center py-2">
        <Base.Track className="h-1 w-full bg-line">
          <Base.Indicator className="bg-accent" />
          <Base.Thumb
            aria-label={name}
            className="h-4 w-2 rounded-ui bg-ink has-[:focus-visible]:outline-2 has-[:focus-visible]:outline-offset-1 has-[:focus-visible]:outline-accent"
          />
        </Base.Track>
      </Base.Control>
    </Base.Root>
  );
}
