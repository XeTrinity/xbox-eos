import { ContextMenu as Base } from "@base-ui/react/context-menu";
import type { ReactElement, ReactNode } from "react";

export type Item = { icon: ReactNode; text: string; act: () => void; disabled?: boolean };

/** `children` is what the menu belongs to. */
export function ContextMenu({ items, children }: { items: Item[]; children: ReactElement }) {
  return (
    <Base.Root>
      <Base.Trigger render={children} />
      <Base.Portal>
        <Base.Positioner className="outline-none">
          <Base.Popup className="min-w-44 rounded-ui border border-line bg-panel p-1 outline-none">
            {items.map((i) => (
              <Base.Item
                key={i.text}
                onClick={i.act}
                disabled={i.disabled}
                className="flex h-8 items-center gap-2.5 rounded-ui px-2 text-[13px] outline-none data-disabled:opacity-40 data-highlighted:bg-raised [&_svg]:size-3.5 [&_svg]:text-muted"
              >
                {i.icon}
                {i.text}
              </Base.Item>
            ))}
          </Base.Popup>
        </Base.Positioner>
      </Base.Portal>
    </Base.Root>
  );
}
