import clsx from "clsx";
import type { ComponentProps } from "react";

const looks = {
  primary: "bg-accent text-on-accent hover:bg-accent/85 border-transparent",
  secondary: "bg-ground text-ink border-line hover:bg-raised",
  ghost: "text-muted border-transparent hover:bg-raised hover:text-ink",
};

type Props = ComponentProps<"button"> & { look?: keyof typeof looks };

export function Button({ look = "secondary", className, ...rest }: Props) {
  return (
    <button
      type="button"
      className={clsx(
        "inline-flex h-8 shrink-0 items-center gap-2 rounded-ui border px-3 text-[13px] font-medium whitespace-nowrap",
        "transition-colors disabled:pointer-events-none disabled:opacity-40 [&_svg]:size-3.5",
        looks[look],
        className,
      )}
      {...rest}
    />
  );
}
