import clsx from "clsx";
import { ArrowUpRight, Cpu, HardDrive, Library, Settings2, type LucideIcon } from "lucide-react";
import type { OldPage } from "./native";

const elsewhere: { page: OldPage; name: string; icon: LucideIcon }[] = [
  { page: "drives", name: "Hard drives", icon: HardDrive },
  { page: "console", name: "Console files", icon: Cpu },
  { page: "settings", name: "Settings", icon: Settings2 },
];

const row = "flex h-8 w-full items-center gap-2.5 rounded-ui px-2 text-[13px] font-medium";

type Props = { onOpen: (page: OldPage) => void; on: boolean; playing: string | null };

export function Sidebar({ onOpen, on, playing }: Props) {
  return (
    <aside className="flex w-52 shrink-0 flex-col border-r border-line max-[760px]:w-12">
      <div data-tauri-drag-region className="flex h-12 items-center gap-2.5 px-4 max-[760px]:px-3.5">
        <svg viewBox="0 0 64 64" className="pointer-events-none size-5 shrink-0" aria-hidden>
          <rect width="64" height="64" className="fill-ink" />
          <path d="M16 36a16 16 0 0 1 32 0z" className="fill-ground" />
          <rect x="12" y="40" width="40" height="5" className="fill-ground" />
        </svg>
        <span className="pointer-events-none font-semibold tracking-tight max-[760px]:hidden">xbox-eos</span>
      </div>
      <nav className="flex-1 space-y-0.5 p-2">
        <div className={clsx(row, "bg-raised")} aria-current="page">
          <Library className="size-4 shrink-0 text-accent" />
          <span className="max-[760px]:hidden">Library</span>
        </div>
        {elsewhere.map(({ page, name, icon: Icon }) => (
          <button
            key={page}
            type="button"
            onClick={() => onOpen(page)}
            title={`${name}, in a separate window`}
            aria-label={name}
            className={clsx(row, "group text-muted hover:bg-raised hover:text-ink")}
          >
            <Icon className="size-4 shrink-0" />
            <span className="max-[760px]:hidden">{name}</span>
            <ArrowUpRight className="ml-auto size-3.5 opacity-0 group-hover:opacity-100 max-[760px]:hidden" />
          </button>
        ))}
      </nav>
      <div className="flex h-12 items-center gap-2.5 border-t border-line px-4 text-[13px] max-[760px]:justify-center">
        <span className={clsx("size-[7px] shrink-0", on ? "bg-good" : "bg-strong")} />
        <span className="truncate text-muted max-[760px]:hidden" role="status">
          {on ? (playing ?? "Dashboard") : "Console is off"}
        </span>
      </div>
    </aside>
  );
}
