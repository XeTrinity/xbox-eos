import clsx from "clsx";
import { Disc3, FolderOpen, Play } from "lucide-react";
import { type Game, reveal } from "./native";
import { Button } from "./ui/button";
import { ContextMenu } from "./ui/context-menu";

export function size(bytes: number) {
  const units = ["bytes", "KB", "MB", "GB"];
  const step = Math.min(Math.floor(Math.log10(Math.max(bytes, 1)) / 3), units.length - 1);
  const n = bytes / 1000 ** step;
  return `${step === 3 && n < 100 ? n.toFixed(1) : Math.round(n)} ${units[step]}`;
}

type Props = { game: Game; playing: boolean; busy: boolean; onPlay: () => void };

export function GameCard({ game, playing, busy, onPlay }: Props) {
  const about = [game.kind === "data" && "Data disc", game.disc && `Disc ${game.disc[0]} of ${game.disc[1]}`, size(game.bytes)];
  const items = [
    { icon: <Play />, text: "Play", act: onPlay, disabled: busy },
    { icon: <FolderOpen />, text: "Show the file", act: () => void reveal(game.path) },
  ];
  return (
    <ContextMenu items={items}>
      <article
        onDoubleClick={() => !busy && onPlay()}
        className={clsx(
          "group flex items-center gap-3.5 rounded-ui border bg-panel p-3 transition-colors",
          playing ? "border-good/50" : "border-line hover:border-strong",
        )}
      >
        <div className="flex size-14 shrink-0 items-center justify-center overflow-hidden border border-line bg-ground">
          {game.picture ? (
            <img src={game.picture} alt="" draggable={false} className="size-full object-cover" />
          ) : (
            <Disc3 className="size-5 text-strong" />
          )}
        </div>
        <div className="min-w-0 flex-1">
          <h3 className="truncate font-medium" title={game.title}>
            {game.title}
          </h3>
          <p className="truncate text-[13px] text-muted">
            {playing ? <span className="text-good">Running</span> : about.filter(Boolean).join(" · ")}
          </p>
        </div>
        {!playing && (
          <Button
            look="ghost"
            disabled={busy}
            onClick={onPlay}
            onDoubleClick={(e) => e.stopPropagation()}
            aria-label={`Play ${game.title}`}
            className="group-hover:bg-accent group-hover:text-on-accent group-hover:hover:bg-accent/85"
          >
            <Play className="fill-current" />
            Play
          </Button>
        )}
      </article>
    </ContextMenu>
  );
}
