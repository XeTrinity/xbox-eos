// Starts dashboards without a window, and tells whether they still come up, draw and answer the
// controller as they did:
//   bun scripts/dashboards.ts --updates DIR            17559, with one host thread and with several
//   bun scripts/dashboards.ts --updates DIR 16197 17349   only these versions
//   --groups     one version of each group (GROUPS below)
//   --all        every version in the folder that can start. Name an older one to see why it cannot
//   --nand DIR   a console of your own too: a folder with nand.bin or updflash.bin, keys.toml and
//                fuses.txt. Can be given more than once, and goes without --updates
//                (tried with 17559; 13604 and older take longer to start and are called failed)
//   --keep       take the new and different pictures of the last run as the right ones, after you
//                looked at them. With names, only those
//   --jobs N     consoles at the same time, by default 4. They need 1 GB of graphics memory each
//   --home DIR   the folder of the right pictures, by default user/test/dashboards of the main
//                checkout, so that worktrees share it
// DIR has files or folders with the version in their name. Without --updates it is XEOS_UPDATES.
//
// It builds xeos first. A console starts, RB goes to the next tab and the guide button opens the
// guide. Before each button and at the end the picture has to stand still. That picture is the same
// in every run, also with several host threads, so no pixel may differ from the right one.
// All are in target/dashboards/index.html. It ends with 1 if anything is not good, also if there
// is nothing to compare with yet.
//
// The pictures show Microsoft's graphics: they stay in user and target, which git ignores.
import { existsSync } from "node:fs";
import { cp, mkdir, readdir, rm } from "node:fs/promises";
import { basename, dirname, join, resolve } from "node:path";
import { pathToFileURL } from "node:url";
import { parseArgs } from "node:util";
import { $ } from "bun";
import { type Picture, read, turn } from "./shared";

/** The one with full support. */
const NEWEST = 17559;
/** One version of each group of dashboards that are alike. */
const GROUPS = [16091, 16197, 16537, 17349, 17489, NEWEST];
/** Updates before this one lack a key or whole files (docs/CONSOLES.md). */
const FIRST = 16091;

const STEPS = ["home", "tab", "guide"] as const;

/** In millions of instructions: a picture every so many, when to press RB and guide, and the end. */
type Plan = { every: number; rb: number; guide: number; end: number };
// Observed: home stands still at 1000 at the latest, a tab 100 after RB, the guide 1500 after the
// button. With a NAND dump the boot chain and the boot animation come first, and home is there at
// 5700 to 7000.
export const UPDATE: Plan = { every: 200, rb: 1450, guide: 1850, end: 3810 };
export const NAND: Plan = { every: 250, rb: 8100, guide: 8600, end: 10510 };

export type Verdict = { state: "good" | "different" | "new" | "failed" | "cannot start"; why: string };
type Shot = { before?: Picture; last?: Picture };
type Run = { name: string; kept: string; version?: number; plan: Plan; from: string[] };

async function main() {
  const { values: options, positionals } = parseArgs({
    allowPositionals: true,
    options: {
      updates: { type: "string", default: process.env.XEOS_UPDATES },
      groups: { type: "boolean" },
      all: { type: "boolean" },
      nand: { type: "string", multiple: true, default: [] },
      keep: { type: "boolean" },
      jobs: { type: "string", default: "4" },
      home: { type: "string" },
    },
  });
  const jobs = Number(options.jobs);
  if (!Number.isInteger(jobs) || jobs < 1) fail("--jobs needs a number.");
  const root = join(import.meta.dir, "..");
  const target = resolve(root, process.env.CARGO_TARGET_DIR ?? "target");
  const out = join(target, "dashboards");
  const git = (await $`git rev-parse --path-format=absolute --git-common-dir`.cwd(root).text()).trim();
  const home = resolve(options.home ?? join(dirname(git), "user/test/dashboards"));
  const up = join(out, "up.json");

  if (options.keep) {
    const there: Record<string, Verdict["state"]> = existsSync(up) ? await Bun.file(up).json() : {};
    const missing = positionals.filter((name) => !(name in there));
    if (missing.length) fail(`The last run has no pictures to keep of ${missing.join(", ")}.`);
    // Good ones may be a little off. To keep those each time would add up.
    const names = positionals.length ? positionals : Object.keys(there).filter((name) => there[name] !== "good");
    if (!names.length) fail("The last run has no new pictures to keep.");
    for (const name of names) {
      await rm(join(home, name), { recursive: true, force: true });
      await cp(join(out, name), join(home, name), { recursive: true });
      console.log(`${name}: kept in ${join(home, name)}`);
    }
    return;
  }

  const runs: Run[] = options.nand.map((dir) => {
    const [nand, keys, fuses] = [["nand.bin", "updflash.bin"], ["keys.toml"], ["fuses.txt"]].map(
      (names) => names.map((n) => resolve(dir, n)).find(existsSync) ?? fail(`${dir} has no ${names.join(" or ")}.`),
    );
    const name = `nand-${basename(dirname(resolve(dir)))}-${basename(resolve(dir))}`;
    return { name, kept: name, plan: NAND, from: ["--nand", nand, "--keys", keys, "--fuses", fuses] };
  });
  if (new Set(runs.map((r) => r.name)).size < runs.length) fail("Two folders for --nand have the same name.");
  if (options.updates || !runs.length || positionals.length || options.groups || options.all) {
    if (!options.updates) fail("--updates needs the folder with the system updates.");
    const folder = resolve(options.updates);
    if (!existsSync(folder)) fail(`${folder} is missing.`);
    const found = versions(await list(folder));
    const starts = [...found.keys()].filter((v) => v >= FIRST);
    const wanted = positionals.length ? positionals.map(Number) : options.all ? starts : options.groups ? GROUPS : [NEWEST];
    if (wanted === starts) console.log(`${found.size - starts.length} updates before ${FIRST} cannot start and are left out`);
    for (const version of new Set(wanted)) {
      const file = found.get(version);
      if (!file && options.groups && !positionals.length) console.log(`${version}: not in ${folder}, left out`);
      else if (!file) fail(`${folder} has no update to ${version}.`);
      else {
        const run = { name: `${version}`, kept: `${version}`, version, plan: UPDATE, from: ["--update", join(folder, file)] };
        runs.push(run);
        if (version === NEWEST) runs.push({ ...run, name: `${version}-parallel`, from: [...run.from, "--parallel"] });
      }
    }
  }

  if (!runs.length) fail(`${options.updates} has no update that can start.`);

  // Before the build, which would replace the program another run is using.
  await turn();
  const build = Bun.spawn(["cargo", "build", "--release", "-p", "xeos"], { cwd: root, stdio: ["ignore", "inherit", "inherit"] });
  if (await build.exited) fail("xeos does not build.");
  const xeos = join(target, "release", process.platform === "win32" ? "xeos.exe" : "xeos");
  await rm(out, { recursive: true, force: true });
  await mkdir(out, { recursive: true });
  const settings = join(out, "console-settings.bin");
  await Bun.write(settings, SET_UP);

  const started = performance.now();
  const verdicts = new Map<string, Verdict>();
  const queue = [...runs];
  const work = async () => {
    for (let run = queue.shift(); run; run = queue.shift()) {
      const from = performance.now();
      const verdict = await check(run, xeos, settings, out, home).catch(
        (e): Verdict => ({ state: "failed", why: e instanceof Error ? e.message : `${e}` }),
      );
      verdicts.set(run.name, verdict);
      console.log(`${run.name}: ${told(verdict)} (${((performance.now() - from) / 1000).toFixed(1)} s)`);
    }
  };
  await Promise.all(Array.from({ length: jobs }, work));

  const page = join(out, "index.html");
  await Bun.write(page, sheet(runs, verdicts, out, home));
  // Pictures that can be kept. The run with several threads is compared with those of the other.
  const own = runs.filter((r) => r.name === r.kept).map((r) => [r.name, verdicts.get(r.name)!.state]);
  await Bun.write(up, JSON.stringify(Object.fromEntries(own.filter(([, state]) => ["good", "different", "new"].includes(state)))));
  const states = [...verdicts.values()].map((v) => v.state);
  const count = (state: Verdict["state"]) => states.filter((s) => s === state).length;
  console.log(
    `${count("good")} good, ${count("different")} different, ${count("failed")} failed, ${count("new")} not compared, ` +
      `${count("cannot start")} cannot start, in ${((performance.now() - started) / 1000).toFixed(0)} s. Look at ${page}`,
  );
  process.exit(states.some((s) => s !== "good" && s !== "cannot start") ? 1 : 0);
}

/**
 * The settings of a console that was set up, in English, as our kernel keeps them: category, number
 * and size, 16 bits each, and the value. 0x40 in 3/12 is what the first setup leaves (observed).
 */
const SET_UP = new Uint8Array([0, 3, 0, 9, 0, 4, 0, 0, 0, 1, 0, 3, 0, 12, 0, 4, 0, 0, 0, 0x40]);

async function check(run: Run, xeos: string, settings: string, out: string, home: string): Promise<Verdict> {
  const LIMIT = 300;
  const { every, rb, guide, end } = run.plan;
  const folder = join(out, run.name);
  const frames = join(folder, "frames");
  await mkdir(frames, { recursive: true });
  const million = (n: number) => String(n * 1e6);
  // A long press goes two tabs on with several threads.
  const pad = `100000000:plug,${million(rb)}:rb/20000000,${million(guide)}:guide/20000000`;
  const how = ["--lax", "--renderer", "gpu", "--fast-drives", "--hdd-scratch", "--rtc", "2013-11-22T12:00"];
  const set = run.version ? ["--settings", settings] : [];
  const look = ["--steps", million(end), "--pad", pad, "--frames", frames, "--every", million(every)];
  const log = join(out, `${run.name}.txt`);
  // Not in the checkout: xeos would take the fonts and keys of its user folder.
  const child = Bun.spawn([xeos, "boot", ...run.from, ...how, ...set, ...look], {
    cwd: out,
    stdout: Bun.file(log),
    stderr: "pipe",
    timeout: LIMIT * 1000,
    windowsHide: true,
  });
  const [code, error] = [await child.exited, await new Response(child.stderr).text()];
  const stop = child.signalCode ? `did not end in ${LIMIT} s` : stopped(await Bun.file(log).text(), error, code);

  // Mostly they are the same files, and to unpack each would take longer than the rest of the check.
  const seen = new Map<number | bigint, Promise<Picture>>();
  const load = async (path: string) => {
    if (!existsSync(path)) return undefined;
    const hash = Bun.hash(await Bun.file(path).arrayBuffer());
    if (!seen.has(hash)) seen.set(hash, read(path));
    return seen.get(hash);
  };
  const shots: Shot[] = [];
  for (const [n, [before, last]] of moments(run.plan).entries()) {
    const file = (at: number) => join(frames, `${String(at).padStart(3, "0")}.png`);
    shots.push({ before: await load(file(before)), last: await load(file(last)) });
    if (shots[n].last) await cp(file(last), join(folder, `${STEPS[n]}.png`));
  }
  await rm(frames, { recursive: true });
  const kept = await Promise.all(STEPS.map((step) => load(join(home, run.kept, `${step}.png`))));
  return judge(run.version, stop, shots, kept);
}

/** Which of the pictures to look at: the last two before each button, and before the end. */
export function moments({ every, rb, guide, end }: Plan): [before: number, last: number][] {
  return [rb, guide, end].map((until) => {
    const last = Math.ceil(until / every) - 1;
    return [last - 1, last];
  });
}

/** Why xeos ended too early, or undefined if it did not. Its exit code alone does not tell. */
export function stopped(log: string, error: string, code: number): string | undefined {
  const stop = log.match(/^STOPPED: (.*?)\r?$/m)?.[1];
  if (stop === "step limit" && !code) return undefined;
  return error.match(/^error: (.*?)\r?$/m)?.[1] ?? (stop !== "step limit" ? stop : undefined) ?? (error.trim() || `ended with ${code}`);
}

export function judge(version: number | undefined, stop: string | undefined, shots: Shot[], kept: (Picture | undefined)[]): Verdict {
  const known = version && version < FIRST && /encrypted with a key|only has what changed|not a system update/.test(stop ?? "");
  if (stop) return { state: known ? "cannot start" : "failed", why: stop };
  const failed = (why: string): Verdict => ({ state: "failed", why });
  const last = shots.map((s) => s.last);
  for (const [n, { before, last }] of shots.entries()) {
    if (!last) return failed(`no picture at the step "${STEPS[n]}"`);
    if (!before || off(before, last)) return failed(`the picture does not stand still at the step "${STEPS[n]}"`);
  }
  const [home, tab, guide] = last as Picture[];
  if (!off(home, tab)) return failed("RB changed nothing: the dashboard is not up, or does not answer the controller");
  if (!off(tab, guide)) return failed("the guide does not open");
  if (kept.some((k) => !k)) return { state: "new", why: "it is up and answers the controller" };
  const changed = STEPS.flatMap((step, n) => {
    const pixels = off(last[n]!, kept[n]!);
    return pixels ? [`${step} (${pixels === Infinity ? "another size" : `${pixels} pixels`})`] : [];
  });
  return changed.length ? { state: "different", why: changed.join(", ") } : { state: "good", why: "" };
}

/** How many pixels differ, Infinity if the sizes do. */
export function off(a: Picture, b: Picture): number {
  // Where the console was interrupted moves rounding: up to 8 pixels were 1 off, none 2 (observed).
  const ALLOWED = 2;
  if (a === b) return 0;
  if (a.width !== b.width || a.height !== b.height) return Infinity;
  const differs = (i: number) => Math.abs(a.rgba[i] - b.rgba[i]) > ALLOWED;
  let count = 0;
  for (let i = 0; i < a.rgba.length; i += 4) if (differs(i) || differs(i + 1) || differs(i + 2)) count++;
  return count;
}

/** The files and folders in a folder, and the files in those. */
async function list(folder: string): Promise<string[]> {
  const inside = async (entry: { name: string; isDirectory(): boolean }) =>
    entry.isDirectory() ? (await readdir(join(folder, entry.name))).map((file) => `${entry.name}/${file}`) : [entry.name];
  return (await Promise.all((await readdir(folder, { withFileTypes: true })).map(inside))).flat();
}

/** The update to use for each version, oldest first. The version is in the name of the file, or of its folder. */
export function versions(files: string[]): Map<number, string> {
  // The one for USB sticks, then other archives, then a package alone, which has little text.
  const rank = (file: string) => (/usb[^/]*\.zip$/i.test(file) ? 0 : /cd\.zip$/i.test(file) ? 2 : /\.zip$/i.test(file) ? 1 : 3);
  const found = new Map<number, string>();
  for (const file of files.filter((f) => /\.(zip|bin)$/i.test(f)).sort((a, b) => rank(a) - rank(b) || (a < b ? -1 : 1))) {
    const version = Number(file.split("/")[0].match(/(?<!\d)\d{4,5}(?!\d)/)?.[0]);
    if (version && !found.has(version)) found.set(version, file);
  }
  return new Map([...found].sort(([a], [b]) => a - b));
}

function told({ state, why }: Verdict) {
  if (state === "new") return `NOT COMPARED, there are no earlier pictures: ${why}. Look at them, then --keep`;
  const what = { good: "good", different: "LOOKS DIFFERENT", failed: "FAILED", "cannot start": "cannot start, as known" }[state];
  return why ? `${what}: ${why}` : what;
}

function sheet(runs: Run[], verdicts: Map<string, Verdict>, out: string, home: string) {
  const picture = (file: string) => (existsSync(file) ? `<img src="${pathToFileURL(file).href}">` : "no picture");
  const parts = runs.map((run) => {
    const verdict = verdicts.get(run.name)!;
    const now = (step: string) => picture(join(out, run.name, `${step}.png`));
    const before = (step: string) => picture(join(home, run.kept, `${step}.png`));
    const row = (cell: (step: string) => string) => STEPS.map((step) => `<div>${cell(step)}</div>`).join("");
    const rows = [row(now)];
    // Below: how it was, and the difference, brighter than it is.
    if (verdict.state === "different") rows.push(row(before), row((step) => `<div class="off">${now(step)}${before(step)}</div>`));
    const title = `<p class="${verdict.state.split(" ")[0]}"><b>${Bun.escapeHTML(run.name)}</b> ${Bun.escapeHTML(told(verdict))}</p>`;
    return `<section>${title}${verdict.state === "cannot start" ? "" : rows.join("")}</section>`;
  });
  return `<!doctype html><meta charset="utf-8"><title>Dashboards</title><style>
body { font: 14px system-ui; background: #222; color: #eee; display: grid; gap: 12px; grid-template-columns: repeat(auto-fill, minmax(600px, 1fr)) }
section { display: grid; gap: 2px; grid-template-columns: repeat(3, 1fr); align-content: start }
p { grid-column: 1 / 4; margin: 0; padding: 4px } img { width: 100%; display: block }
.good { background: #164 } .new { background: #650 } .different, .failed { background: #822 }
.off { position: relative; isolation: isolate; filter: brightness(8) }
.off img + img { position: absolute; inset: 0; height: 100%; mix-blend-mode: difference }
</style>${parts.join("\n")}`;
}

function fail(why: string): never {
  console.error(why);
  process.exit(2);
}

if (import.meta.main) await main();
