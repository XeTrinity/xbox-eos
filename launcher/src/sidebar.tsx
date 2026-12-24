import clsx from "clsx";
import { Cpu, HardDrive, Library, Settings2 } from "lucide-react";

const pages = [
  { page: "library", name: "Library", icon: Library },
  { page: "drives", name: "Hard drives", icon: HardDrive },
  { page: "console", name: "Console files", icon: Cpu },
  { page: "settings", name: "Settings", icon: Settings2 },
] as const;

export type PageName = (typeof pages)[number]["page"];

type Props = { page: PageName; onGo: (page: PageName) => void; on: boolean; playing: string | null };

export function Sidebar({ page: here, onGo, on, playing }: Props) {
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
        {pages.map(({ page, name, icon: Icon }) => (
          <button
            key={page}
            type="button"
            onClick={() => onGo(page)}
            aria-label={name}
            aria-current={page === here ? "page" : undefined}
            className={clsx(
              "flex h-8 w-full items-center gap-2.5 rounded-ui px-2 text-[13px] font-medium",
              page === here ? "bg-raised" : "text-muted hover:bg-raised hover:text-ink",
            )}
          >
            <Icon className={clsx("size-4 shrink-0", page === here && "text-accent")} />
            <span className="max-[760px]:hidden">{name}</span>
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
