import clsx from "clsx";
import { Disc3, Play, TriangleAlert } from "lucide-react";
import type { ReactNode } from "react";
import { discOf, GameMenu, isBlocked, size, type ViewProps } from "./game";
import type { Game } from "./native";
import { Button } from "./ui/button";

export function Cards(props: ViewProps) {
  const blocked = props.games.filter(isBlocked);
  const playable = props.games.filter((g) => !isBlocked(g));
  return (
    <div className="space-y-8 p-4">
      {playable.length > 0 && (
        <Section name="Games" count={playable.length}>
          <div className="grid grid-cols-[repeat(auto-fill,minmax(290px,1fr))] gap-3">
            {playable.map((g) => (
              <Card key={g.path} game={g} {...props} />
            ))}
          </div>
        </Section>
      )}
      {blocked.length > 0 && (
        <Section name="Cannot start" count={blocked.length}>
          <ul className="divide-y divide-line rounded-ui border border-line">
            {blocked.map((g) => (
              <GameMenu key={g.path} game={g} {...props}>
                <li className="flex h-11 items-center gap-3 pr-1.5 pl-3">
                  <TriangleAlert className="size-3.5 shrink-0 text-warn" />
                  <span className="min-w-0 flex-1 truncate text-[13px]" title={g.title}>
                    {g.title}
                  </span>
                  <Button look="ghost" onClick={() => props.act.explain(g)}>
                    See why
                  </Button>
                </li>
              </GameMenu>
            ))}
          </ul>
        </Section>
      )}
    </div>
  );
}

function Section({ name, count, children }: { name: string; count: number; children: ReactNode }) {
  return (
    <section>
      <h2 className="mb-2.5 text-[13px] font-medium">
        {name} <span className="ml-1 font-normal text-muted">{count}</span>
      </h2>
      {children}
    </section>
  );
}

function Card({ game, playing, busy, act }: ViewProps & { game: Game }) {
  const runs = playing === game.path;
  return (
    <GameMenu game={game} busy={busy} act={act}>
      <article
        onDoubleClick={() => !busy && act.play(game)}
        className={clsx(
          "group flex items-center gap-3.5 rounded-ui border bg-panel p-3 transition-colors",
          runs ? "border-good/50" : "border-line hover:border-strong",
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
            {runs ? <span className="text-good">Running</span> : [discOf(game), size(game.bytes)].filter(Boolean).join(" · ")}
          </p>
        </div>
        {!runs && <PlayButton game={game} busy={busy} act={act} />}
      </article>
    </GameMenu>
  );
}

/** Lights up with the `group` it is in. */
export function PlayButton({ game, busy, act }: Pick<ViewProps, "busy" | "act"> & { game: Game }) {
  return (
    <Button
      look="ghost"
      disabled={busy}
      onClick={() => act.play(game)}
      onDoubleClick={(e) => e.stopPropagation()}
      aria-label={`Play ${game.title}`}
      className="group-hover:bg-accent group-hover:text-on-accent group-hover:hover:bg-accent/85"
    >
      <Play className="fill-current" />
      Play
    </Button>
  );
}
