import { Popover } from "@base-ui/react/popover";
import { TriangleAlert } from "lucide-react";
import type { ReactNode } from "react";

export function Warning({ title, children }: { title: string; children: ReactNode }) {
  return (
    <Popover.Root>
      <Popover.Trigger openOnHover delay={100} aria-label={title} className="-my-1 shrink-0 rounded-ui p-1 text-warn hover:bg-raised">
        <TriangleAlert className="size-4" />
      </Popover.Trigger>
      <Popover.Portal>
        <Popover.Positioner sideOffset={6} align="start" collisionPadding={12} className="outline-none">
          <Popover.Popup className="max-w-80 rounded-ui border border-line bg-raised px-3.5 py-3 text-[13px] outline-none">
            <Popover.Title className="font-medium">{title}</Popover.Title>
            <Popover.Description className="mt-1 text-pretty text-muted">{children}</Popover.Description>
          </Popover.Popup>
        </Popover.Positioner>
      </Popover.Portal>
    </Popover.Root>
  );
}
