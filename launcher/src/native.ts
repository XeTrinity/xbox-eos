import { convertFileSrc, invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

export type Game = {
  path: string;
  title: string;
  bytes: number;
  disc: [number, number] | null;
  kind: "game" | "data" | "unplayable";
  trouble: string | null;
  /** An address for an `<img>`. */
  picture: string | null;
  /** Whether the user has chosen the picture. A game's own is an icon of 64 pixels. */
  covered: boolean;
};

export type View = "cards" | "covers" | "list";
/** The colours are `#rrggbb`. */
export type Library = { ready: boolean; accent: string; on_accent: string; view: View; games: Game[] };
export type Running = { disc: string | null };
/** Pages the emulator's own window still has. */
export type OldPage = "drives" | "console" | "settings";

export async function library() {
  const found = await invoke<Library>("library");
  for (const g of found.games) g.picture &&= convertFileSrc(g.picture, "picture");
  return found;
}
export const setView = (view: View) => invoke<void>("set_view", { view });
/** Without a picture the game gets its own back. */
export const setCover = (path: string, png: string | null) => invoke<void>("set_cover", { path, png });
export const addFolder = () => invoke<void>("add_folder");
export const play = (disc: string | null) => invoke<void>("play", { disc });
export const running = () => invoke<Running | null>("running");
export const reveal = (path: string) => invoke<void>("reveal", { path });
export const openPage = (page: OldPage) => invoke<void>("open_page", { page });

/** Tells when the console goes on or off, and its last words if it broke down. */
export const onConsole = (then: (lastWords: string | null) => void) =>
  listen<string | null>("console", (e) => then(e.payload));

/** Tells when a page in a separate window was closed. */
export const onPageClosed = (then: () => void) => listen("page-closed", then);
