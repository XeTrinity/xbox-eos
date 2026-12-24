import { Dialog as Base } from "@base-ui/react/dialog";
import type { ReactNode } from "react";
import { Button } from "./button";

type Props = {
  open: boolean;
  onClose: () => void;
  title: string;
  children: ReactNode;
  /** The word on the button that closes it. */
  close?: string;
  /** Other buttons, after that one. */
  actions?: ReactNode;
};

export function Dialog({ open, onClose, title, children, close = "Close", actions }: Props) {
  return (
    <Base.Root modal="trap-focus" open={open} onOpenChange={(next) => !next && onClose()}>
      <Base.Portal>
        <Base.Backdrop className="fixed inset-0 bg-ground/70 transition-opacity duration-100 data-ending-style:opacity-0 data-starting-style:opacity-0" />
        <Base.Popup className="fixed top-1/2 left-1/2 w-[min(460px,calc(100vw-48px))] -translate-1/2 rounded-ui border border-line bg-panel transition-opacity duration-100 outline-none data-ending-style:opacity-0 data-starting-style:opacity-0">
          <div className="space-y-3 p-5 wrap-anywhere">
            <Base.Title className="text-[15px] font-semibold text-pretty">{title}</Base.Title>
            {children}
          </div>
          <div className="flex justify-end gap-2 border-t border-line px-5 py-3">
            <Base.Close render={<Button />}>{close}</Base.Close>
            {actions}
          </div>
        </Base.Popup>
      </Base.Portal>
    </Base.Root>
  );
}
