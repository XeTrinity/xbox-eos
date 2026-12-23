import clsx from "clsx";
import type { ComponentProps } from "react";

export function Field({ className, ...rest }: ComponentProps<"input">) {
  return (
    <input
      className={clsx(
        "h-8 min-w-0 rounded-ui border border-line bg-ground px-2.5 text-[13px] outline-none select-text placeholder:text-muted focus:border-accent",
        className,
      )}
      {...rest}
    />
  );
}
