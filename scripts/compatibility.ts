// Writes docs/COMPATIBILITY.md and the part of README.md about games from docs/compatibility.toml:
//   bun scripts/compatibility.ts           after a change to that file
//   bun scripts/compatibility.ts --check   only tell whether both are up to date
//   bun scripts/compatibility.ts --old 90  which reports are older than so many days, oldest first
// The start of the data file tells what goes into a report.
import { join } from "node:path";
import { parseArgs } from "node:util";

/** From the least to the most. What each takes is in the data file, and nothing else counts. */
export const STATES = ["nothing", "intro", "menus", "in-game", "held-up", "finished"] as const;
export type State = (typeof STATES)[number];
const KERNELS = { nand: "own NAND", update: "our own kernel" } as const;
const RENDERERS = { card: "drawn by the graphics card", software: "drawn in software" } as const;

export type Report = {
  state: State;
  kernel: keyof typeof KERNELS;
  console: string;
  renderer: keyof typeof RENDERERS;
  date: string;
  version: string;
  computer: string;
  reached: string;
  minutes: number;
  scripted?: boolean;
  problems?: string[];
  again?: string;
};
export type Target = { fps: number; low?: number; source: string; note?: string };
export type Speed = {
  scene: string;
  where: string;
  fps: number;
  low: number;
  gaps: number;
  seconds: number;
  date: string;
  version: string;
  computer: string;
};
export type Game = { title: string; id: string; needs?: string; report?: Report[]; target?: Target; speed?: Speed };
export type Data = { state: Record<State, { name: string; test: string }>; computer: Record<string, string>; game: Game[] };

export function check(data: Data): string[] {
  const wrong: string[] = [];
  const titles = new Set<string>();
  for (const state of STATES) if (!data.state?.[state]?.name || !data.state[state].test) wrong.push(`[state.${state}] needs a name and a test.`);
  for (const game of data.game ?? []) {
    const say = (what: string) => wrong.push(`${game.title ?? "A game without a title"}: ${what}`);
    if (!/^[0-9A-F]{8}$/.test(game.id ?? "")) say("id has to be the eight digits of its title ID.");
    // Not by the ID: GTA IV and Episodes from Liberty City have the same one.
    if (titles.has(game.title)) say("is there twice. One entry for each game.");
    titles.add(game.title);
    const dated = (what: string, r: { date: string; version: string; computer: string }) => {
      const day = typeof r.date === "string" && /^\d{4}-\d\d-\d\d$/.test(r.date) && !Number.isNaN(Date.parse(r.date));
      if (!day) say(`${what}: date has to be like "2027-01-31", with the quotes.`);
      if (!r.version) say(`${what}: version is missing, a release or a commit.`);
      if (!data.computer?.[r.computer]) say(`${what}: there is no [computer] called ${r.computer}.`);
    };
    const kernels = (game.report ?? []).map((r) => r.kernel);
    if (new Set(kernels).size < kernels.length) say("has two reports for one kernel. Replace the old one: git keeps it.");
    for (const r of game.report ?? []) {
      dated("report", r);
      if (!STATES.includes(r.state)) say(`there is no state ${r.state}. There are: ${STATES.join(", ")}.`);
      if (!KERNELS[r.kernel]) say(`kernel has to be one of ${Object.keys(KERNELS).join(", ")}.`);
      if (!RENDERERS[r.renderer]) say(`renderer has to be one of ${Object.keys(RENDERERS).join(", ")}.`);
      if (!r.console) say("report: console is missing, such as Trinity 17559.");
      if (!r.reached) say("report: reached is missing. How far did it get?");
      if (!(r.minutes > 0)) say("report: minutes is missing. How long was it played?");
      if (r.state === "held-up" && r.minutes < 30) say(`"${data.state?.[r.state]?.name}" takes 30 minutes, not ${r.minutes}.`);
      if ((r.state === "held-up" || r.state === "finished") && r.scripted) say("a script can only prove the states up to in-game.");
      if (STATES.indexOf(r.state) < STATES.indexOf("in-game") && !r.problems?.length && !game.needs) say("say under problems why it got no further.");
    }
    if (game.target && !(game.target.fps > 0 && /^https?:\/\//.test(game.target.source ?? ""))) say("a target needs fps and the address of its source.");
    if (game.speed) {
      dated("speed", game.speed);
      const { scene, where, fps, low, gaps, seconds } = game.speed;
      if (!scene || !where || ![fps, low, gaps, seconds].every(Number.isFinite)) say("speed needs scene, where, fps, low, gaps and seconds.");
    }
  }
  return wrong;
}

const best = (game: Game) => Math.max(-1, ...(game.report ?? []).map((r) => STATES.indexOf(r.state)));

export function reached(data: Data, state: State) {
  const at = STATES.indexOf(state);
  return data.game.filter((g) => (at ? best(g) >= at : best(g) === at)).length;
}

/** Two percent are within what runs of the same build differ by. */
export function meets(speed: Pick<Speed, "fps" | "low" | "gaps">, target: Target) {
  const slow: string[] = [];
  if (speed.fps < target.fps * 0.98) slow.push("rate");
  if (speed.low < (target.low ?? target.fps) * 0.9) slow.push("1% low");
  if (speed.gaps > 0) slow.push("sound");
  return slow;
}

const cell = (text: string) => text.replaceAll("|", "\\|").replaceAll("\n", " ");
const table = (head: string[], rows: string[][]) =>
  [head, head.map(() => "---"), ...rows.map((r) => r.map(cell))].map((r) => `| ${r.join(" | ")} |`).join("\n");
const anchor = (title: string) =>
  title
    .toLowerCase()
    .replace(/[^\p{L}\p{N} -]/gu, "")
    .replaceAll(" ", "-");
const byTitle = (a: Game, b: Game) => a.title.localeCompare(b.title, "en");
const length = (minutes: number) => (minutes < 1 ? "under a minute" : `${minutes} min`);

function speedCell(game: Game) {
  const { speed, target } = game;
  if (!speed) return "Not measured";
  const slow = target ? meets(speed, target) : undefined;
  return `${speed.fps}${slow === undefined ? "" : slow.length ? `, too slow (${slow.join(", ")})` : ", like a console"}`;
}

export function page(data: Data): string {
  const tested = data.game.filter((g) => g.report?.length);
  const games = [...tested].sort((a, b) => best(b) - best(a) || byTitle(a, b));
  const count = tested.length;
  const states = [...STATES].reverse();
  const overview = states.map((s) => {
    const n = reached(data, s);
    return [`**${data.state[s].name}**`, data.state[s].test, `${n} of ${count}`];
  });
  const rows = games.map((g) => {
    const top = g.report!.find((r) => STATES.indexOf(r.state) === best(g))!;
    return [`[${g.title}](#${anchor(g.title)})`, data.state[top.state].name, top.reached, length(top.minutes), speedCell(g), top.version, top.date];
  });
  const details = [...games].sort(byTitle).map((g) => {
    const lines = [`### ${g.title}`, "", `Title ID ${g.id}.${g.needs ? ` Needs ${g.needs}, which the emulator does not have.` : ""}`];
    for (const r of g.report!) {
      const how = `${length(r.minutes)}${r.scripted ? ", played by a script" : ""}, ${RENDERERS[r.renderer]}`;
      lines.push("", `**${data.state[r.state].name}** with ${KERNELS[r.kernel]} (${r.console}): ${r.reached}`);
      lines.push("", `- ${r.date}, version ${r.version}, ${how}, on ${data.computer[r.computer]}`);
      for (const p of r.problems ?? []) lines.push(`- ${p}`);
      if (r.again) lines.push(`- To see it again: ${r.again}`);
    }
    if (g.target) {
      const low = g.target.low ? `, at times down to ${g.target.low}` : "";
      lines.push("", `A real console: ${g.target.fps} pictures a second${low} ([source](${g.target.source})).${g.target.note ? ` ${g.target.note}` : ""}`);
    }
    if (g.speed) {
      const s = g.speed;
      const gaps = s.gaps ? `the sound ran out ${s.gaps} times` : "no gaps in the sound";
      lines.push("", `Here: ${s.fps}, 1% low ${s.low}, ${gaps}. Scene \`${s.scene}\`: ${s.where}, ${s.seconds} seconds, ${s.date}, version ${s.version}, on ${data.computer[s.computer]}.`);
    }
    return lines.join("\n");
  });
  return `<!-- Made by scripts/compatibility.ts from compatibility.toml. Change that file, not this one. -->

# Games

What happened with each game we tried, and how far it got. [How to add one](../CONTRIBUTING.md#report-a-game).

No game here is called playable: that takes somebody who played it to its end. A state only says what somebody
saw in the time given beside it. How fast a game runs and what is wrong with it stand apart from it.

## How far they get

A game has the highest state whose test it passed. The last column counts the games that got at least so
far, and in the last row those that do not start.

${table(["State", "What it takes", "Games"], overview)}

## All games

"Pictures a second" is from a fixed place in the game, and "like a console" means that it reached
[the target](#speed).

${table(["Game", "State", "How far", "Played for", "Pictures a second", "Version", "Date"], rows)}

## Speed

The target is what the game does on a real Xbox 360, if somebody published that. A scene reaches it with:

- the same pictures a second, or at most 2% fewer
- a 1% low (the rate during the slowest hundredth of the pictures) of at least 90% of the lowest a real console shows
- no gap in the sound

A game that waits for the display can be at 30 with time to spare or with none, so for a change to the
emulator [compare the times of its parts](DEVELOPMENT.md#checking-games) as well.

## Each game

${details.join("\n\n")}
`;
}

const MARKS = ["<!-- games: made by scripts/compatibility.ts -->", "<!-- /games -->"];

export function readme(text: string, data: Data): string {
  const [from, to] = MARKS.map((m) => text.indexOf(m));
  if (from < 0 || to < from) throw new Error("README.md has lost the marks around its part about games.");
  const count = data.game.filter((g) => g.report?.length).length;
  const rows = [...STATES].reverse().flatMap((s) => {
    const n = reached(data, s);
    return n ? [[data.state[s].name, data.state[s].test, `${n} of ${count}`]] : [];
  });
  const part = `${MARKS[0]}\n${table(["Gets at least this far", "What that means", "Games we tried"], rows)}\n`;
  return text.slice(0, from) + part + text.slice(to);
}

if (import.meta.main) {
  const { values: options } = parseArgs({ options: { check: { type: "boolean" }, old: { type: "string" } } });
  const root = join(import.meta.dir, "..");
  const file = (path: string) => Bun.file(join(root, path));
  const data = Bun.TOML.parse(await file("docs/compatibility.toml").text()) as Data;
  const wrong = check(data);
  if (wrong.length) {
    console.error(wrong.join("\n"));
    process.exit(1);
  }
  if (options.old !== undefined) {
    const days = Number(options.old);
    if (!(days >= 0)) throw new Error("--old needs a number of days.");
    const reports = data.game.flatMap((g) => (g.report ?? []).map((r) => ({ ...r, title: g.title })));
    const old = reports.filter((r) => Date.now() - Date.parse(r.date) > days * 86_400_000).sort((a, b) => a.date.localeCompare(b.date));
    for (const r of old) console.log(`${r.date}  ${r.version}  ${r.kernel.padEnd(6)}  ${r.title}: ${data.state[r.state].name}`);
    console.log(`${old.length} of ${reports.length} reports`);
    process.exit(0);
  }
  const old = await file("README.md").text();
  const made = { "docs/COMPATIBILITY.md": page(data), "README.md": readme(old, data) };
  let stale = false;
  for (const [path, text] of Object.entries(made)) {
    const now = (await file(path).exists()) ? (await file(path).text()).replaceAll("\r\n", "\n") : "";
    if (now === text.replaceAll("\r\n", "\n")) continue;
    stale = true;
    if (options.check) console.error(`${path} is not up to date. Run bun scripts/compatibility.ts.`);
    else await Bun.write(join(root, path), text);
  }
  if (options.check && stale) process.exit(1);
}
