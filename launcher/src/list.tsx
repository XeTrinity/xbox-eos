import clsx from "clsx";
import { ArrowDown, ArrowUp, Disc3, TriangleAlert } from "lucide-react";
import { useState } from "react";
import { PlayButton } from "./cards";
import { discOf, GameMenu, isBlocked, size, type ViewProps } from "./game";
import type { Game } from "./native";
import { Button } from "./ui/button";

type Order = { by: "title" | "bytes"; down: boolean };

const columns = "grid grid-cols-[minmax(0,1fr)_80px_72px_92px] items-center gap-3 px-4";

/** What cannot start comes last, whatever the order. */
function inOrder(games: Game[], { by, down }: Order) {
  return games.toSorted((a, b) => {
    const way = by === "title" ? a.title.localeCompare(b.title) : a.bytes - b.bytes;
    return Number(isBlocked(a)) - Number(isBlocked(b)) || (down ? -way : way);
  });
}

export function List(props: ViewProps) {
  const [order, setOrder] = useState<Order>({ by: "title", down: false });
  const column = (by: Order["by"], name: string) => {
    const Arrow = order.down ? ArrowDown : ArrowUp;
    const chosen = order.by === by;
    return (
      <div role="columnheader" aria-sort={!chosen ? "none" : order.down ? "descending" : "ascending"}>
        <button
          type="button"
          onClick={() => setOrder({ by, down: chosen ? !order.down : by === "bytes" })}
          className={clsx("flex h-8 w-full items-center gap-1 hover:text-ink", by === "bytes" && "justify-end", chosen && "text-ink")}
        >
          {name}
          {chosen && <Arrow className="size-3" />}
        </button>
      </div>
    );
  };
  return (
    <div role="table" aria-label="Games" className="text-[13px]">
      <div role="row" className={clsx(columns, "sticky top-0 z-10 border-b border-line bg-ground text-[12px] text-muted")}>
        {column("title", "Name")}
        <div role="columnheader">Disc</div>
        {column("bytes", "Size")}
        <div role="columnheader" aria-label="Start" />
      </div>
      {inOrder(props.games, order).map((g) => (
        <Row key={g.path} game={g} {...props} />
      ))}
    </div>
  );
}

function Row({ game, playing, busy, act }: ViewProps & { game: Game }) {
  const runs = playing === game.path;
  const blocked = isBlocked(game);
  return (
    <GameMenu game={game} busy={busy} act={act}>
      <div
        role="row"
        onDoubleClick={() => !blocked && !busy && act.play(game)}
        className={clsx(columns, "group relative min-h-12 border-b border-line/60 py-1.5 hover:bg-panel", runs && "bg-panel")}
      >
        <div role="cell" className="flex min-w-0 items-center gap-3">
          {runs && <span className="absolute inset-y-0 left-0 w-0.5 bg-good" />}
          <span className="flex size-8 shrink-0 items-center justify-center overflow-hidden bg-raised">
            {blocked ? (
              <TriangleAlert className="size-4 text-warn" />
            ) : game.picture ? (
              <img src={game.picture} alt="" draggable={false} className="size-full object-cover" />
            ) : (
              <Disc3 className="size-4 text-strong" />
            )}
          </span>
          <span className="min-w-0">
            <span className="block truncate font-medium" title={game.title}>
              {game.title}
            </span>
            {blocked && <span className="block truncate text-[12px] text-muted">{game.trouble}</span>}
          </span>
        </div>
        <div role="cell" className="text-muted">
          {discOf(game)}
        </div>
        <div role="cell" className="text-right text-muted tabular-nums">
          {game.bytes > 0 && size(game.bytes)}
        </div>
        <div role="cell" className="flex justify-end">
          {runs ? (
            <span className="px-3 text-good">Running</span>
          ) : blocked ? (
            <Button look="ghost" onClick={() => act.explain(game)}>
              See why
            </Button>
          ) : (
            <PlayButton game={game} busy={busy} act={act} />
          )}
        </div>
      </div>
    </GameMenu>
  );
}
