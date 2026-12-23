import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

export type Game = {
  path: string;
  title: string;
  bytes: number;
  disc: [number, number] | null;
  kind: "game" | "data" | "unplayable";
  trouble: string | null;
  picture: string | null;
};

/** The colours are `#rrggbb`. */
export type Library = { ready: boolean; accent: string; on_accent: string; games: Game[] };
export type Running = { disc: string | null };
/** Pages the emulator's own window still has. */
export type OldPage = "drives" | "console" | "settings";

export const library = () => invoke<Library>("library");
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
