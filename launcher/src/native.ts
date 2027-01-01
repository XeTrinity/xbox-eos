import { Channel, convertFileSrc, invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

export type Game = {
  path: string;
  title: string;
  bytes: number;
  disc: [number, number] | null;
  kind: "game" | "data" | "unplayable";
  trouble: string | null;
  download: boolean;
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
/** Look for the names and pictures of games that are new here. True if there are some to show, and then
 * there may be more. */
export const lookInside = () => invoke<boolean>("look_inside");
/** Without a picture the game gets its own back. */
export const setCover = (path: string, png: string | null) => invoke<void>("set_cover", { path, png });
export const reveal = (path: string) => invoke<void>("reveal", { path });

export type Running = { disc: string | null; state: "starting" | "running" | "paused" | "stopped" };

export const play = (disc: string | null) => invoke<void>("play", { disc });
export const running = () => invoke<Running | null>("running");
/** Tells when the console goes on or off, and its last words if it broke down. */
export const onConsole = (then: (lastWords: string | null) => void) =>
  listen<string | null>("console", (e) => then(e.payload));
export const onConsoleState = (then: () => void) => listen("console-state", then);
export const order = (order: "pause" | "run" | "restart" | "off") => invoke<void>("order", { order });

export type View = "cards" | "covers" | "list";
export type Mouse = "off" | "pointer" | "stick";
export type Region = "free" | "north-america" | "europe" | "australia" | "japan" | "korea";
/** What the page may change by itself. Colours are `#rrggbb`. */
export type Settings = {
  accent: string;
  view: View;
  /** From 0 to 1. */
  volume: number;
  mute: boolean;
  fullscreen: boolean;
  /** Whether the console's drives are quicker than real ones. */
  fast_drives: boolean;
  /** Whose games a console that starts from Microsoft's update plays. */
  region: Region;
  mouse: Mouse;
};
export type Preferences = Settings & {
  on_accent: string;
  folders: string[];
  home: string;
  drives_folder: string;
  /** How much is kept to load faster, in bytes. */
  cache: number;
  /** Whether the console's files are there. */
  ready: boolean;
  /** Whether there is one with a NAND backup, in use or not. */
  own_console: boolean;
  /** The dashboard of Microsoft's update that the console starts from, or null for the user's NAND files. */
  update: number | null;
  /** Why the settings had to start afresh. Told once. */
  trouble: string | null;
};

export const preferences = () => invoke<Preferences>("preferences");
export const changeSettings = (change: Partial<Settings>) => invoke<void>("change_settings", { change });
export const addFolder = () => invoke<void>("add_folder");
export const removeFolder = (path: string) => invoke<void>("remove_folder", { path });
export const openLicenses = () => invoke<void>("open_licenses");
export const clearCache = () => invoke<void>("clear_cache");
export const openHome = () => invoke<void>("open_home");

/** What the user can set in the console's dashboard as well. Null is what was never
 * chosen, for `wide` a size that leaves no choice, and for `start_disc` Media Center. */
export type DashboardOptions = {
  language: number | null;
  country: number | null;
  size: string | null;
  wide: boolean | null;
  zone: string | null;
  daylight_saving: boolean;
  day_of_24_hours: boolean;
  first_setup: boolean;
  start_disc: boolean | null;
  sounds: boolean;
};
export type ConsoleOptions = {
  now: DashboardOptions;
  choices: { languages: [number, string][]; countries: [number, string][]; sizes: string[]; zones: string[] };
};

/** Null without a console. */
export const consoleOptions = () => invoke<ConsoleOptions | null>("console_options");
/** Only while the console is off. */
export const changeConsoleOptions = (change: Partial<DashboardOptions>) => invoke<void>("change_console_options", { change });

export type Named = { name: string; label: string };
export type Control = { id: string; name: string; keys: Named[]; button: Named | null };
export type Controls = {
  controls: Control[];
  changed: boolean;
  /** The names of keys by the `key` or `code` of a keyboard event. */
  keys: Record<string, string>;
  /** The names of a gamepad's buttons in the order of `Gamepad.buttons`. */
  buttons: string[];
  game_bar: boolean;
};

export const openGameBarSettings = () => invoke<void>("open_game_bar_settings");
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
/** `gb` is the size of the drive, `on_disk` the room its file takes on this computer.
 * `unread_by` is the console's dashboard, if it cannot read the drive. */
export type Drive = {
  path: string;
  name: string;
  attached: boolean;
  usb: boolean;
  gb: number;
  on_disk: number | null;
  unread_by: number | null;
} & (
  | ({ state: "ready" } & Inside)
  | { state: "blank" }
  | { state: "plain" }
  | { state: "in_use" }
  | { state: "bad"; why: string }
);
/** There is no telling how far it is while `all` is 0. */
export type Progress = { done: number; all: number };

export const drives = () => invoke<Drive[]>("drives");
export const pickDriveFolder = () => invoke<string | null>("pick_drive_folder");
export const newDriveName = (folder: string, usb: boolean) => invoke<string>("new_drive_name", { folder, usb });
export const makeDrive = (folder: string, name: string, gb: number, usb: boolean) =>
  invoke<void>("make_drive", { folder, name, gb, usb });
export const connectDrive = (path: string) => invoke<void>("connect_drive", { path });
export const disconnectDrive = (path: string) => invoke<void>("disconnect_drive", { path });
export const unlinkDrive = (path: string) => invoke<void>("unlink_drive", { path });
/** Without files the user is asked for them. */
export const addDrives = (files: string[] | null) => invoke<void>("add_drives", { files });
export const formatDrive = (drive: string, then: (p: Progress) => void) =>
  invoke<void>("format_drive", { drive, progress: new Channel(then) });
export const growDrive = (drive: string, gb: number, then: (p: Progress) => void) =>
  invoke<void>("grow_drive", { drive, gb, progress: new Channel(then) });
/** Tells what came of it, or null if the user chose nothing. */
export const install = (drive: string, files: string[] | null, then: (p: Progress) => void) =>
  invoke<string | null>("install", { drive, files, progress: new Channel(then) });
/** Tells the folder the user chose, if any. */
export const copyOut = (drive: string, path: string[], then: (p: Progress) => void) =>
  invoke<string | null>("copy_out", { drive, path, progress: new Channel(then) });

export type About = {
  board: string | null;
  storage: string | null;
  dashboard: number | null;
  region: string | null;
  made: string | null;
};
export const aboutConsole = () => invoke<About | null>("about_console");

export type Need = { state: "good" | "bad"; text: string } | { state: "missing" };
export type Setup = {
  ready: boolean;
  in_place: boolean;
  unsaved: boolean;
  about: About | null;
  nand: Need;
  cpu_key: Need;
  onebl: Need;
  security_value: Need;
  warnings: string[];
  /** Paths, each with why the file is of no use. */
  refused: [string, string][];
};

/** `saved` is null while something is missing, and otherwise tells whether there was any news. */
export type Taken = { setup: Setup; saved: boolean | null; trouble: string | null };

/** With `afresh`, what the user has brought and is not in place is forgotten. */
export const consoleFiles = (afresh: boolean) => invoke<Setup>("console_files", { afresh });
/** A console that is whole is put in place at once, as with `typeKey`. */
export const addFiles = (paths: string[]) => invoke<Taken>("add_files", { paths });
export const pickFiles = () => invoke<string[]>("pick_files");
export const typeKey = (text: string) => invoke<Taken>("type_key", { text });
/** One of the user's own. `about` is null if it cannot start, as without its keys. `chosen` is the one to start,
 * if the console does not start from Microsoft's update. */
export type Own = { id: string; name: string | null; about: About | null; chosen: boolean };
export const ownConsoles = () => invoke<Own[]>("own_consoles");
/** Tells what is wrong with the hard drive, if anything is. Only while the console is off. */
export const useConsole = (id: string) => invoke<string | null>("use_console", { id });
/** An empty name takes it away. */
export const renameConsole = (id: string, name: string) => invoke<void>("rename_console", { id, name });
/** Start on one more console: `addFiles` and `typeKey` are for it then, until it is whole or `consoleFiles(true)`. */
export const newConsole = () => invoke<Setup>("new_console");
/** Without an id it is the one in use. Another then takes its place, if there is one. */
export const unlinkConsole = (id?: string) => invoke<Setup>("unlink_console", { id });
export const resetConsole = () => invoke<void>("reset_console");

/** A system update that is `here` or that Microsoft has for download, which is `offered`. */
export type Version = { dashboard: number; bytes: number; here: boolean; offered: boolean };
export type Updates = {
  /** The newest first. */
  versions: Version[];
  used: number | null;
  /** Whether the console the user has chosen can be started. */
  ready: boolean;
};

export const updates = () => invoke<Updates>("updates");
/** Tells whether it is there now. It is not if the user stopped it. */
export const downloadUpdate = (dashboard: number, then: (p: Progress) => void) =>
  invoke<boolean>("download_update", { dashboard, progress: new Channel(then) });
export const stopDownload = () => invoke<void>("stop_download");
export const pickUpdate = () => invoke<string | null>("pick_update");
/** Whether a file is meant as a system update. */
export const isUpdate = (path: string) => invoke<boolean>("is_update", { path });
/** Tells its dashboard. */
export const addUpdate = (path: string) => invoke<number>("add_update", { path });
/** Start from the user's NAND files with null. Tells what is wrong with the hard drive, if anything is. */
export const useUpdate = (dashboard: number | null) => invoke<string | null>("use_update", { dashboard });
/** What to tell the user about their drives before they start this one, or with null `console` of their own,
 * or the one in use. */
export const updateWarnings = (dashboard: number | null, console?: string) =>
  invoke<string[]>("update_warnings", { dashboard, console });
export const deleteUpdate = (dashboard: number) => invoke<void>("delete_update", { dashboard });
