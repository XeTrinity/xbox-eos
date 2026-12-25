import { FolderOpen, ImageOff, ImagePlus, Play, TriangleAlert } from "lucide-react";
import type { ReactElement } from "react";
import type { Game } from "./native";
import { ContextMenu, type Item } from "./ui/context-menu";

/** What every way to show the library is given. */
export type ViewProps = {
  games: Game[];
  /** The path of the game that runs. */
  playing: string | null;
  /** Whether no game can be started now. */
  busy: boolean;
  act: Record<"play" | "explain" | "reveal" | "choose" | "uncover", (game: Game) => void>;
};

export const isBlocked = (g: Game) => g.kind === "unplayable";

export const discOf = (g: Game) =>
  g.kind === "data" ? "Data disc" : g.download ? "Download" : g.disc ? `Disc ${g.disc[0]} of ${g.disc[1]}` : null;

export function size(bytes: number) {
  const units = ["bytes", "KB", "MB", "GB"];
  const step = Math.min(Math.floor(Math.log10(Math.max(bytes, 1)) / 3), units.length - 1);
  const n = bytes / 1000 ** step;
  return `${step === 3 && n < 100 ? n.toFixed(1) : Math.round(n)} ${units[step]}`;
}

type MenuProps = Pick<ViewProps, "busy" | "act"> & { game: Game; children: ReactElement };

export function GameMenu({ game, busy, act, children }: MenuProps) {
  const items: Item[] = isBlocked(game)
    ? [{ icon: <TriangleAlert />, text: "See why", act: () => act.explain(game) }]
    : [
        { icon: <Play />, text: "Play", act: () => act.play(game), disabled: busy },
        { icon: <ImagePlus />, text: "Choose a cover…", act: () => act.choose(game) },
      ];
  if (game.covered) items.push({ icon: <ImageOff />, text: "Remove the cover", act: () => act.uncover(game) });
  items.push({ icon: <FolderOpen />, text: "Show the file", act: () => act.reveal(game) });
  return <ContextMenu items={items}>{children}</ContextMenu>;
}
