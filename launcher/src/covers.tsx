import clsx from "clsx";
import { Disc3, Play, TriangleAlert } from "lucide-react";
import { discOf, GameMenu, isBlocked, size, type ViewProps } from "./game";
import type { Game } from "./native";

export function Covers(props: ViewProps) {
  return (
    <div className="grid grid-cols-[repeat(auto-fill,minmax(150px,1fr))] gap-x-4 gap-y-6 p-4">
      {props.games.map((g) => (
        <Cover key={g.path} game={g} {...props} />
      ))}
    </div>
  );
}

function Cover({ game, playing, busy, act }: ViewProps & { game: Game }) {
  const runs = playing === game.path;
  const blocked = isBlocked(game);
  const about = blocked ? "Cannot start" : [discOf(game), size(game.bytes)].filter(Boolean).join(" · ");
  return (
    <GameMenu game={game} busy={busy} act={act}>
      <div className="min-w-0">
        <button
          type="button"
          disabled={!blocked && busy}
          onClick={() => (blocked ? act.explain(game) : act.play(game))}
          aria-label={blocked ? `Why ${game.title} cannot start` : `Play ${game.title}`}
          className={clsx(
            "group relative block aspect-3/4 w-full overflow-hidden rounded-ui border bg-panel text-left",
            runs ? "border-good" : "border-line enabled:hover:border-strong",
          )}
        >
          <Art game={game} dim={blocked} />
          {blocked && <TriangleAlert className="absolute top-2.5 right-2.5 size-4 text-warn" />}
          <span
            className={clsx(
              "absolute inset-x-0 bottom-0 flex h-10 items-center justify-center gap-2 text-[13px] font-medium",
              "opacity-0 transition-opacity group-enabled:group-hover:opacity-100 group-focus-visible:opacity-100",
              blocked ? "bg-raised text-ink" : "bg-accent text-on-accent",
            )}
          >
            {!blocked && <Play className="size-3.5 fill-current" />}
            {blocked ? "See why" : "Play"}
          </span>
        </button>
        <h3 className="mt-2.5 truncate text-[13px] font-medium" title={game.title}>
          {game.title}
        </h3>
        <p className="truncate text-[12px] text-muted">{runs ? <span className="text-good">Running</span> : about}</p>
      </div>
    </GameMenu>
  );
}

/** A game's own icon is too small to fill the place, so it lies on a blur of itself. */
function Art({ game, dim }: { game: Game; dim: boolean }) {
  if (!game.picture) {
    return (
      <span className={clsx("flex size-full flex-col justify-between p-3", dim && "opacity-35")}>
        <Disc3 className="size-5 text-strong" />
        <span className="line-clamp-6 text-[17px] leading-[21px] font-semibold tracking-tight text-pretty text-muted">{game.title}</span>
      </span>
    );
  }
  if (game.covered) {
    return <img src={game.picture} alt="" draggable={false} className={clsx("size-full object-cover", dim && "opacity-35")} />;
  }
  return (
    <span className={clsx("block size-full", dim && "opacity-35")}>
      <img src={game.picture} alt="" draggable={false} className="absolute inset-0 size-full scale-150 object-cover opacity-45 blur-2xl" />
      <img src={game.picture} alt="" draggable={false} className="absolute top-1/2 left-1/2 size-20 -translate-1/2" />
    </span>
  );
}
