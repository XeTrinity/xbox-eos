import { Channel, convertFileSrc, invoke } from "@tauri-apps/api/core";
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

export async function library() {
  const games = await invoke<Game[]>("library");
  for (const g of games) g.picture &&= convertFileSrc(g.picture, "picture");
  return games;
}
/** Without a picture the game gets its own back. */
export const setCover = (path: string, png: string | null) => invoke<void>("set_cover", { path, png });
export const reveal = (path: string) => invoke<void>("reveal", { path });

export type Running = { disc: string | null };

export const play = (disc: string | null) => invoke<void>("play", { disc });
export const running = () => invoke<Running | null>("running");
/** Tells when the console goes on or off, and its last words if it broke down. */
export const onConsole = (then: (lastWords: string | null) => void) =>
  listen<string | null>("console", (e) => then(e.payload));

export type View = "cards" | "covers" | "list";
/** What the page may change by itself. Colours are `#rrggbb`. */
export type Settings = {
  accent: string;
  view: View;
  /** From 0 to 1. */
  volume: number;
  mute: boolean;
  software: boolean;
  parallel: boolean;
  strict: boolean;
  fullscreen: boolean;
};
export type Preferences = Settings & {
  on_accent: string;
  folders: string[];
  home: string;
  /** How much is kept to load faster, in bytes. */
  cache: number;
  /** Whether the console's files are there. */
  ready: boolean;
  /** Why the settings had to start afresh. Told once. */
  trouble: string | null;
};

export const preferences = () => invoke<Preferences>("preferences");
export const changeSettings = (change: Partial<Settings>) => invoke<void>("change_settings", { change });
export const addFolder = () => invoke<void>("add_folder");
export const removeFolder = (path: string) => invoke<void>("remove_folder", { path });
export const licenses = () => invoke<string>("licenses");
export const clearCache = () => invoke<void>("clear_cache");
export const openHome = () => invoke<void>("open_home");

export type Named = { name: string; label: string };
export type Control = { id: string; name: string; keys: Named[]; button: Named | null };
export type Controls = {
  controls: Control[];
  changed: boolean;
  /** The names of keys by the `key` or `code` of a keyboard event. */
  keys: Record<string, string>;
  /** The names of a gamepad's buttons in the order of `Gamepad.buttons`. */
  buttons: string[];
};

export const controls = () => invoke<Controls>("controls");
export const bindKey = (id: string, key: string) => invoke<Controls>("bind_key", { id, key });
export const bindButton = (id: string, button: string) => invoke<Controls>("bind_button", { id, button });
export const resetControls = () => invoke<Controls>("reset_controls");

/** Something a player would know by its name. */
export type Thing = {
  kind: "game" | "add-on" | "update" | "save" | "profile" | "other";
  name: string;
  game: string;
  title: string;
  bytes: number;
  path: string[];
};
/** `inside` is null for a file. */
export type Node = { name: string; bytes: number; inside: Node[] | null };
export type Inside = { bytes: number; free: number; contents: Thing[]; files: Node[] };
/** `listed` tells whether the user put it on the list, so that it can be taken off. */
/** `on_disk` is the room its file takes on this computer. */
export type Drive = { path: string; name: string; attached: boolean; listed: boolean; on_disk: number | null } & (
  | ({ state: "ready" } & Inside)
  | { state: "blank"; bytes: number }
  | { state: "in_use" }
  | { state: "bad"; why: string }
);
/** There is no telling how far it is while `all` is 0. */
export type Progress = { done: number; all: number };

export const drives = () => invoke<Drive[]>("drives");
export const makeDrive = (name: string, gb: number) => invoke<void>("make_drive", { name, gb });
export const attachDrive = (path: string | null) => invoke<void>("attach_drive", { path });
export const forgetDrive = (path: string) => invoke<void>("forget_drive", { path });
/** Without files the user is asked for them. */
export const addDrives = (files: string[] | null) => invoke<void>("add_drives", { files });
export const formatDrive = (drive: string, then: (p: Progress) => void) =>
  invoke<void>("format_drive", { drive, progress: new Channel(then) });
/** Tells what came of it, or null if the user chose nothing. */
export const install = (drive: string, files: string[] | null, then: (p: Progress) => void) =>
  invoke<string | null>("install", { drive, files, progress: new Channel(then) });
/** Tells the folder the user chose, if any. */
export const copyOut = (drive: string, path: string[], then: (p: Progress) => void) =>
  invoke<string | null>("copy_out", { drive, path, progress: new Channel(then) });

export type Need = { state: "good" | "bad"; text: string } | { state: "missing" };
export type Setup = {
  ready: boolean;
  nand: Need;
  fuses: Need;
  onebl: Need;
  security_value: Need;
  warnings: string[];
  /** Paths, each with what the file is. */
  found: [string, string][];
  /** Paths, each with why the file is of no use. */
  refused: [string, string][];
};

/** Starts over with what is in the user's folder. */
export const consoleFiles = () => invoke<Setup>("console_files");
export const addFiles = (paths: string[]) => invoke<Setup>("add_files", { paths });
export const pickFiles = (folder: boolean) => invoke<Setup | null>("pick_files", { folder });
/** Tells what the key is as well. */
export const typeKey = (text: string) => invoke<[string, Setup]>("type_key", { text });
/** Tells what went wrong after the files were in place. */
export const useFiles = () => invoke<string | null>("use_files");
