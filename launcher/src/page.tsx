import { ArrowLeft } from "lucide-react";
import type { ReactNode } from "react";
import { Button } from "./ui/button";
import { WindowButtons } from "./window-buttons";

type Props = {
  name: string;
  /** For a page that another one opened. */
  back?: () => void;
  tools?: ReactNode;
  children: ReactNode;
};

/** A page under a header that stands in for the window's title bar. */
export function Page({ name, back, tools, children }: Props) {
  return (
    <main className="flex min-w-0 flex-1 flex-col">
      <header data-tauri-drag-region className="flex h-12 shrink-0 items-center gap-2 border-b border-line pl-4">
        {back && (
          <Button look="ghost" aria-label="Back" title="Back" className="-ml-2.5" onClick={back}>
            <ArrowLeft />
          </Button>
        )}
        <h1 className="pointer-events-none mr-auto font-medium">{name}</h1>
        {tools}
        <WindowButtons />
      </header>
      <div className="min-h-0 flex-1 overflow-y-auto">{children}</div>
    </main>
  );
}

/** What pages other than the library are made of, one below the other. */
export function Column({ children }: { children: ReactNode }) {
  return <div className="mx-auto max-w-[760px] space-y-8 px-6 py-6">{children}</div>;
}

export function Group({ name, children }: { name: string; children: ReactNode }) {
  return (
    <section>
      <h2 className="mb-2.5 text-[13px] font-medium">{name}</h2>
      <div className="divide-y divide-line rounded-ui border border-line bg-panel">{children}</div>
    </section>
  );
}

/** One thing of a group, with what there is to do about it on the right. */
export function Row({ name, about, children }: { name: ReactNode; about?: ReactNode; children?: ReactNode }) {
  return (
    <div className="flex min-h-13 items-center gap-4 px-4 py-2.5">
      <div className="min-w-0 flex-1">
        <div className="text-[13px] font-medium">{name}</div>
        {about && <div className="text-[13px] text-pretty text-muted">{about}</div>}
      </div>
      {children}
    </div>
  );
}
