// Plays saved scenes of games, to see and hear what is wrong with them and what a change did:
//   bun scripts/games.ts              every scene
//   bun scripts/games.ts halo4 gta5   only these
// Each leaves target/games/NAME.png: eight moments of the scene, then its sound from low (bottom)
// to high. A click is a thin upright line there and a gap a dark one. The moments in full size
// and the sound are in target/games/NAME. They are compared with those that were kept.
//   --keep       compare with what it is like now from here on
//   --speed      measure frame times and sound in a window instead, one game at a time and as fast
//                as the console was. Leave the computer alone meanwhile
//   --against DIR  and those of another checkout in turn, for before and after, and tell what got
//                worse. That fails too
//   --rounds N   with --against, how often to measure each, by default 4. More tell smaller
//                differences apart
//   --renderers  draw the first moment in software too, and tell which draws differ
//   --fast       use more threads for one game. No run is like another then, so nothing is
//                compared and no scene is made: only for a look
//   --make       start from power-on again, and save the scene anew
//   --jobs N     games at the same time, by default 3. This does not change what they do
//   --home DIR   the folder of the scenes, by default user/test of the main checkout, so that
//                worktrees share it
// It runs what is in target/release of the checkout it is in. Only one run at a time has the
// graphics card, whichever checkout it is from: others wait.
//
// That folder has `Test drive.img`, which stays as it is, and `scenes.toml`:
//   [skate3]
//   disc = "D:/Games/Skate 3.iso"
//   way = "10500:plug,12000:a"   # what to press from power-on, as xeos --pad has it, but
//   start = 45000                # in millions of instructions; the scene is saved here
//   press = "100:b"              # what to press in the check, counted from there
//   length = 4000
//   wrong = "The sky is black."  # what is known to be wrong in what was kept
// A scene is only good for the drive's contents and the format of saved states it was made
// with. If the format, its way or its start changes it is made again without asking, and has to
// be looked at once.
import { existsSync } from "node:fs";
import { cp, mkdir, rename, rm } from "node:fs/promises";
import { createServer } from "node:net";
import { dirname, join, resolve } from "node:path";
import { parseArgs } from "node:util";
import { deflateSync, inflateSync } from "node:zlib";
import { $ } from "bun";
import { compare } from "./speed";

type Scene = { disc: string; way: string; start: number; press?: string; length: number; wrong?: string };
type Picture = { width: number; height: number; rgba: Uint8Array };

const root = join(import.meta.dir, "..");
const { values: options, positionals } = parseArgs({
  allowPositionals: true,
  options: {
    keep: { type: "boolean" },
    speed: { type: "boolean" },
    against: { type: "string" },
    rounds: { type: "string", default: "4" },
    renderers: { type: "boolean" },
    fast: { type: "boolean" },
    make: { type: "boolean" },
    jobs: { type: "string", default: "3" },
    home: { type: "string" },
  },
});
const speed = options.speed || options.against !== undefined;
const jobs = Number(options.jobs);
if (!Number.isInteger(jobs) || jobs < 1) fail("--jobs needs a number.");
const rounds = options.against === undefined ? 1 : Number(options.rounds);
if (!Number.isInteger(rounds) || (options.against !== undefined && rounds < 2)) fail("--rounds needs a number from 2.");
if (options.fast && (options.keep || options.make)) fail("--fast goes with neither --keep nor --make: no other run would be like it.");
if (speed && (options.keep || options.renderers || options.fast)) fail("--speed goes with none of --keep, --renderers and --fast.");
if (options.renderers && options.keep) fail("--renderers does not play a whole scene, so there is nothing to keep.");

const git = (await $`git rev-parse --path-format=absolute --git-common-dir`.cwd(root).text()).trim();
const home = resolve(options.home ?? join(dirname(git), "user/test"));
const user = join(dirname(git), "user");
const drive = join(home, "Test drive.img");
const list = join(home, "scenes.toml");
const program = (name: string, checkout = root) =>
  join(checkout, "target/release", process.platform === "win32" ? `${name}.exe` : name);
const checkouts = options.against === undefined ? [root] : [root, resolve(options.against)];
const nand = join(user, "nand.bin");
const programs = [program("xeos"), ...(speed ? checkouts.map((c) => program("xe-view", c)) : [])];
for (const needed of [list, drive, ...programs, ...(speed ? [nand] : [])]) if (!existsSync(needed)) fail(`${needed} is missing.`);

const scenes = Bun.TOML.parse(await Bun.file(list).text()) as Record<string, Scene>;
const unknown = positionals.filter((name) => !scenes[name]);
if (unknown.length) fail(`No scene is called ${unknown.join(", ")}. There are: ${Object.keys(scenes).join(", ")}.`);
const names = positionals.length ? [...new Set(positionals)] : Object.keys(scenes);

const formats = await Promise.all(checkouts.map(formatOf));
const format = formats[0];
if (!format) fail("STATE_FORMAT is not where it was.");
if (formats.some((f) => f !== format)) fail("The other checkout cannot read the saved states of this one.");
const states = join(home, "states", format);
const out = join(root, "target/games");
// They hold code of the console, and another build empties them: so in user, but of this checkout.
const caches = join(root, "user/test/cache");
await Promise.all([states, out].map((d) => mkdir(d, { recursive: true })));

const MOMENTS = 8;
const ALLOWED_PERCENT = 0.5;
const ALLOWED_STEP = 8;
const RATE = 48000;
const million = (n: number | string) => String(Math.round(Number(n) * 1e6));

await turn();
let bad = 0;
const queue = [...names];
await Promise.all(Array.from({ length: speed ? 1 : jobs }, work));
process.exit(bad ? 1 : 0);

async function work() {
  for (let name = queue.shift(); name; name = queue.shift()) {
    const lines: string[] = [];
    try {
      await make(name);
      if (speed) await measure(name, lines);
      else if (options.renderers) await renderers(name, lines);
      else await check(name, lines);
    } catch (e) {
      bad++;
      lines.unshift(`FAILED: ${e instanceof Error ? e.message : e}`);
    }
    if (scenes[name].wrong) lines.push(`known to be wrong: ${scenes[name].wrong}`);
    console.log(`${name}: ${lines.join("\n  ")}`);
  }
}

async function make(name: string) {
  const scene = scenes[name];
  const state = join(states, `${name}.state`);
  const from = join(states, `${name}.json`);
  const wanted = JSON.stringify({ way: scene.way, start: scene.start });
  if (!options.make && existsSync(state) && existsSync(from) && (await Bun.file(from).text()) === wanted) return;
  // With --fast the presses come at other moments, and some games end up elsewhere.
  if (options.fast) throw new Error("there is no scene yet. Make it without --fast");
  console.log(`${name}: starting it from power-on`);
  const part = `${state}.new`;
  const way = ["--rtc", "2010-11-04T12:00", "--steps", million(scene.start), "--save", part];
  await play(name, [...way, ...pad(scene.way, 0)], join(out, `${name}-start.txt`), 1200);
  // What was kept goes with the old scene: the new one can be some frames off.
  await Promise.all([from, join(states, name)].map((f) => rm(f, { recursive: true, force: true })));
  await rename(part, state);
  await Bun.write(from, wanted);
}

async function check(name: string, lines: string[]) {
  const scene = scenes[name];
  const folder = join(out, name);
  const sheet = join(out, `${name}.png`);
  await Promise.all([folder, sheet].map((f) => rm(f, { recursive: true, force: true })));
  await mkdir(folder, { recursive: true });
  const sound = join(folder, "sound.wav");
  const last = join(folder, `${String(MOMENTS).padStart(3, "0")}.png`);
  // Where a run stops for a picture moves its timing a little, so it is always at the same places.
  const look = ["--frames", folder, "--every", million(scene.length / MOMENTS), "--frame", last, "--wav", sound];
  const { seconds, log } = await play(name, [...look, ...resume(name, scene.length)], join(folder, "log.txt"), 300);

  const files = Array.from({ length: MOMENTS }, (_, n) => `${String(n + 1).padStart(3, "0")}.png`);
  const load = (from: string) => Promise.all(files.map(async (f) => (existsSync(join(from, f)) ? read(join(from, f)) : undefined)));
  const pictures = await load(folder);
  if (!pictures.some(Boolean)) throw new Error(`it showed no picture, see ${join(folder, "log.txt")}`);
  const samples = await listen(sound);
  await Bun.write(sheet, png(overview(pictures, samples)));
  lines.push(`${seconds.toFixed(1)} s, ${sheet}`);

  const kept = join(states, name);
  if (options.fast) {
    lines[0] = `not compared, ${lines[0]}`;
  } else if (options.keep || !existsSync(kept)) {
    await rm(kept, { recursive: true, force: true });
    await cp(folder, kept, { recursive: true });
    lines[0] = `kept. Look at it: ${lines[0]}`;
  } else {
    const before = await load(kept);
    const off = pictures.map((p, n) => (p && before[n] ? difference(p, before[n]) : p || before[n] ? 100 : 0));
    const changed = off.flatMap((percent, n) => (percent > ALLOWED_PERCENT ? [`${files[n]} ${percent.toFixed(1)}%`] : []));
    const heard = await listen(join(kept, "sound.wav"));
    const from = samples.findIndex((s, i) => s !== heard[i]);
    const other = from >= 0 || samples.length !== heard.length;
    if (changed.length) lines.push(`pictures differ: ${changed.join(", ")} from those in ${kept}`);
    if (other) lines.push(`sound differs from ${((from < 0 ? samples.length : from) / 2 / RATE).toFixed(2)} s on`);
    if (changed.length || other) bad++;
    lines[0] = `${changed.length || other ? "DIFFERENT" : "as it was"}, ${lines[0]}`;
  }
  lines.push(...hear(samples, log));
}

async function measure(name: string, lines: string[]) {
  const scene = scenes[name];
  // There the pad goes by seconds. What is held for long in the scene is held to the end.
  const events = (scene.press ?? "").split(",").filter(Boolean).flatMap((e) => {
    const [at, what] = e.trim().split(":");
    const [control, length = "12"] = what.split("/");
    const [key, to = "100"] = control.split("=");
    const from = Number(at) / 1000;
    const down = `${from}:${key}=${to}`;
    return Number(length) < 1000 ? [down, `${from + 0.3}:${key}=0`] : [down];
  });
  // A folder of its own, so that the user's settings neither matter nor change.
  const own = join(out, "user");
  const files = ["--nand", nand, "--keys", join(user, "keys.toml"), "--fuses", join(user, "fuses.txt")];
  const set = ["--user", own, ...files, "--hdd", drive, "--hdd-scratch", "--disc", scene.disc, "--mute"];
  const how = [...set, "--load", join(states, `${name}.state`), ...(events.length ? ["--pad", events.join(",")] : [])];

  const run = async (n: number, report: string) => {
    const exe = program("xe-view", checkouts[n]);
    const cache = join(caches, `speed-${n}`);
    await Promise.all([own, cache].map((d) => mkdir(d, { recursive: true })));
    await rm(report, { force: true });
    const all = [exe, ...how, "--cache", cache, "--warm", "8", "--bench", "10", "--out", report];
    const view = Bun.spawn(all, { cwd: dirname(user), stdout: "ignore", stderr: "pipe", timeout: 90_000 });
    const [code, error] = [await view.exited, (await new Response(view.stderr).text()).trim()];
    if (code || !existsSync(report)) throw new Error(error || `the window ended with ${view.signalCode ?? code}`);
    const text = (await Bun.file(report).text()).trimEnd();
    if (!/^shown +\d/m.test(text)) throw new Error(`it showed no pictures, see ${report}`);
    return text.split("\n");
  };
  const report = (n: number, round: number) =>
    join(out, checkouts.length > 1 ? `${name}-speed-${n ? "other" : "this"}-${round}.txt` : `${name}-speed.txt`);

  // What a new program compiles the first time it sees a scene would count as slowness.
  for (const [n, checkout] of checkouts.entries()) {
    const exe = program("xe-view", checkout);
    const seen = join(caches, `speed-${n}`, `${name}.seen`);
    const which = `${exe} ${Bun.file(exe).lastModified}`;
    if (existsSync(seen) && (await Bun.file(seen).text()) === which) continue;
    await run(n, report(n, 1));
    await Bun.write(seen, which);
  }
  const reports: string[][] = checkouts.map(() => []);
  for (let round = 1; round <= rounds; round++) {
    // Not always the same one first: a computer gets slower as it gets warm.
    const order = [...checkouts.keys()];
    for (const n of round % 2 ? order : order.reverse()) reports[n].push((await run(n, report(n, round))).join("\n"));
  }
  if (checkouts.length > 1) {
    const { lines: changes, slower } = compare(reports[1], reports[0]);
    if (slower) bad++;
    lines.push(`${slower ? "SLOWER" : "not slower"} than ${checkouts[1]}, by ${rounds} runs of each`, ...changes);
  }
  lines.push("fps of the pictures that were shown, that the game made, and by the console's own clock");
  for (const [n, checkout] of checkouts.entries()) {
    const text = reports[n][0].split("\n").filter((l) => !/^ +[\d.]+ ms at/.test(l));
    lines.push(`${checkouts.length > 1 ? `${checkout}: ` : ""}${report(n, 1)}`, ...text);
  }
}

async function renderers(name: string, lines: string[]) {
  const folder = join(out, `${name}-renderers`);
  await rm(folder, { recursive: true, force: true });
  await mkdir(folder, { recursive: true });
  const { log } = await play(name, ["--compare", folder, ...resume(name, 200)], join(folder, "log.txt"), 300);
  const draws = [...log.matchAll(/^ +(draw +\d+ resolves (\d+)x(\d+) .*?), (\d+) by more than 1, most (\d+)$/gm)];
  const off = draws.filter(([, , w, h, more]) => Number(more) > (Number(w) * Number(h) * ALLOWED_PERCENT) / 100);
  lines.push(`${off.length} of ${draws.length} pictures that it drew differ between the renderers, see ${folder}`);
  lines.push(...off.slice(0, 5).map(([line]) => line.trim()));
  lines.push(...[...log.matchAll(/^ +(note: .*)$/gm)].map(([, note]) => note));
}

function fail(why: string): never {
  console.error(why);
  process.exit(2);
}

async function formatOf(checkout: string) {
  const machine = Bun.file(join(checkout, "crates/xe-machine/src/lib.rs"));
  if (!(await machine.exists())) fail(`${checkout} is no checkout.`);
  // An older program would write states of another format than the one read here.
  const old = programs.find((p) => p.startsWith(join(checkout, "target")) && Bun.file(p).lastModified < machine.lastModified);
  if (old) fail(`${old} is older than its source. Build it first.`);
  return (await machine.text()).match(/STATE_FORMAT: u64 = 0x([\w]+)/)?.[1].replaceAll("_", "").slice(-4);
}

function resume(name: string, length: number) {
  const { start, press } = scenes[name];
  return ["--load", join(states, `${name}.state`), "--steps", million(start + length), ...pad(press, start)];
}

function pad(events: string | undefined, from: number) {
  if (!events) return [];
  const moved = events.split(",").map((e) => {
    const [at, what] = e.trim().split(":");
    const [control, length] = what.split("/");
    return `${million(from + Number(at))}:${control}${length ? `/${million(length)}` : ""}`;
  });
  return ["--pad", moved.join(",")];
}

async function play(name: string, how: string[], file: string, limit: number) {
  await rm(file, { force: true });
  const started = performance.now();
  // Only one console at a time can use a cache.
  const files = ["--hdd", drive, "--hdd-scratch", "--disc", scenes[name].disc, "--cache", join(caches, name)];
  const threads = options.fast ? ["--parallel"] : [];
  const run = Bun.spawn([program("xeos"), "boot", "--lax", "--renderer", "gpu", ...files, ...threads, ...how], {
    cwd: dirname(user),
    stdout: Bun.file(file),
    stderr: "pipe",
    timeout: limit * 1000,
    windowsHide: true,
  });
  const [code, error] = [await run.exited, (await new Response(run.stderr).text()).trim()];
  const seconds = (performance.now() - started) / 1000;
  if (run.signalCode || seconds >= limit) throw new Error(`stopped after ${limit} s, see ${file}`);
  const log = await Bun.file(file).text();
  const stop = log.match(/^STOPPED: (.*)$/m)?.[1];
  if (code || stop !== "step limit") throw new Error(`${error || stop || `ended with ${code}`}, see ${file}`);
  return { seconds, log };
}

/** Wait until no other run is on. The system gives the port back even if one is killed. */
async function turn() {
  const PORT = 36036;
  for (let told = false; ; told = true) {
    const server = createServer();
    const free = await new Promise<boolean>((done, broken) => {
      server.once("error", (e: NodeJS.ErrnoException) => (e.code === "EADDRINUSE" ? done(false) : broken(e)));
      server.listen({ host: "127.0.0.1", port: PORT, exclusive: true }, () => done(true));
    });
    if (free) return server.unref();
    if (!told) console.log("Waiting for another run to end.");
    await Bun.sleep(1000);
  }
}

async function listen(path: string) {
  const file = await Bun.file(path).arrayBuffer();
  return new Int16Array(file, 44, (file.byteLength - 44) >> 1);
}

function hear(samples: Int16Array, log: string) {
  const found: string[] = [];
  const say = (what: string, at: number[]) => {
    // Left and right mostly have the same fault at the same time.
    const apart = at.sort((a, b) => a - b).filter((n, i) => !i || n - at[i - 1] > RATE / 100);
    if (apart.length) found.push(`sound: ${what} ${apart.length} times, first at ${(apart[0] / RATE).toFixed(3)} s`);
  };
  const damaged = Number(log.match(/XMA frames, (\d+) of them damaged/)?.[1]);
  if (damaged) found.push(`sound: ${damaged} XMA frames were damaged`);
  const [clipped, gaps, clicks]: number[][] = [[], [], []];
  const length = samples.length >> 1;
  let loudest = 0;
  for (const side of [0, 1]) {
    const x = (n: number) => samples[2 * n + side];
    const bend = (n: number) => Math.abs(x(n + 1) - 2 * x(n) + x(n - 1));
    let [flat, still, usual] = [0, 0, 0];
    for (let n = 1; n < length - 1; n++) {
      loudest = Math.max(loudest, Math.abs(x(n)));
      flat = Math.abs(x(n)) >= 32767 && x(n) === x(n - 1) ? flat + 1 : 0;
      if (flat === 3) clipped.push(n);
      still = x(n) === 0 ? still + 1 : 0;
      if (still === RATE / 500 && Math.abs(x(n - still)) > 300) gaps.push(n - still);
      if (bend(n) > 3000 && bend(n) > 12 * usual) clicks.push(n);
      usual = Math.max(bend(n), usual * 0.99);
    }
  }
  if (loudest < 8) found.push("sound: there is none");
  say("too loud and cut flat", clipped);
  say("breaks off", gaps);
  say("clicks", clicks);
  return found;
}

function overview(pictures: (Picture | undefined)[], samples: Int16Array): Picture {
  const [across, w, h, low] = [4, 480, 270, 256];
  const rows = Math.ceil(pictures.length / across);
  const sheet = { width: across * w, height: rows * h + low, rgba: new Uint8Array(4 * across * w * (rows * h + low)).fill(255) };
  const dot = (x: number, y: number, rgb: number[]) => sheet.rgba.set(rgb, 4 * (y * sheet.width + x));
  for (const [n, p] of pictures.entries()) {
    for (let y = 0; y < h; y++) {
      for (let x = 0; x < w; x++) {
        dot((n % across) * w + x, Math.floor(n / across) * h + y, p ? mean(p, x / w, y / h, 1 / w, 1 / h) : [255, 0, 255]);
      }
    }
  }
  const size = 2 * low;
  const length = samples.length >> 1;
  for (let x = 0; x < sheet.width; x++) {
    const from = Math.floor((x * Math.max(0, length - size)) / sheet.width);
    const [re, im] = [new Float64Array(size), new Float64Array(size)];
    for (let n = 0; n < size && from + n < length; n++) {
      const both = samples[2 * (from + n)] + samples[2 * (from + n) + 1];
      re[n] = (both / 65536) * (0.5 - 0.5 * Math.cos((2 * Math.PI * n) / size));
    }
    fourier(re, im);
    for (let y = 0; y < low; y++) {
      const decibels = 20 * Math.log10((4 * Math.hypot(re[y], im[y])) / size + 1e-9);
      const v = Math.max(0, Math.min(255, (255 * (decibels + 100)) / 100));
      dot(x, sheet.height - 1 - y, [v, v, v]);
    }
  }
  return sheet;
}

function mean(p: Picture, x: number, y: number, w: number, h: number) {
  const [left, top] = [Math.floor(x * p.width), Math.floor(y * p.height)];
  const right = Math.min(p.width, Math.max(left + 1, Math.round((x + w) * p.width)));
  const bottom = Math.min(p.height, Math.max(top + 1, Math.round((y + h) * p.height)));
  const sum = [0, 0, 0];
  for (let v = top; v < bottom; v++) {
    for (let u = left; u < right; u++) for (const c of [0, 1, 2]) sum[c] += p.rgba[4 * (v * p.width + u) + c];
  }
  return sum.map((s) => s / ((right - left) * (bottom - top)));
}

/** A fast Fourier transform in place. The length has to be a power of two. */
function fourier(re: Float64Array, im: Float64Array) {
  const size = re.length;
  for (let i = 1, j = 0; i < size; i++) {
    let bit = size >> 1;
    for (; j & bit; bit >>= 1) j ^= bit;
    j ^= bit;
    if (i < j) [re[i], re[j], im[i], im[j]] = [re[j], re[i], im[j], im[i]];
  }
  for (let half = 1; half < size; half *= 2) {
    for (let k = 0; k < half; k++) {
      const [c, s] = [Math.cos((-Math.PI * k) / half), Math.sin((-Math.PI * k) / half)];
      for (let a = k; a < size; a += 2 * half) {
        const b = a + half;
        const [x, y] = [re[b] * c - im[b] * s, re[b] * s + im[b] * c];
        [re[b], im[b]] = [re[a] - x, im[a] - y];
        re[a] += x;
        im[a] += y;
      }
    }
  }
}

function png({ width, height, rgba }: Picture) {
  const line = 4 * width;
  const raw = Buffer.alloc((line + 1) * height);
  for (let y = 0; y < height; y++) raw.set(rgba.subarray(y * line, (y + 1) * line), y * (line + 1) + 1);
  const head = Buffer.alloc(13);
  head.writeUInt32BE(width, 0);
  head.writeUInt32BE(height, 4);
  head.set([8, 6], 8);
  const part = (kind: string, data: Uint8Array) => {
    const body = Buffer.concat([Buffer.from(kind, "latin1"), data]);
    const [size, sum] = [Buffer.alloc(4), Buffer.alloc(4)];
    size.writeUInt32BE(data.length);
    sum.writeUInt32BE(Bun.hash.crc32(body));
    return Buffer.concat([size, body, sum]);
  };
  const start = Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]);
  return Buffer.concat([start, part("IHDR", head), part("IDAT", deflateSync(raw)), part("IEND", Buffer.alloc(0))]);
}

async function read(path: string): Promise<Picture> {
  const file = Buffer.from(await Bun.file(path).arrayBuffer());
  const [width, height] = [file.readUInt32BE(16), file.readUInt32BE(20)];
  if (file.readUInt16BE(24) !== 0x806) throw new Error(`${path} is no picture made by xeos`);
  const parts: Buffer[] = [];
  for (let at = 8; at < file.length; ) {
    const length = file.readUInt32BE(at);
    if (file.toString("latin1", at + 4, at + 8) === "IDAT") parts.push(file.subarray(at + 8, at + 8 + length));
    at += length + 12;
  }
  const data = inflateSync(Buffer.concat(parts));
  const line = 4 * width;
  const rgba = new Uint8Array(line * height);
  for (let y = 0; y < height; y++) {
    const from = y * (line + 1);
    const to = y * line;
    const filter = data[from];
    for (let x = 0; x < line; x++) {
      const left = x < 4 ? 0 : rgba[to + x - 4];
      const up = y ? rgba[to + x - line] : 0;
      const corner = x < 4 || !y ? 0 : rgba[to + x - line - 4];
      const guess =
        filter === 0 ? 0 : filter === 1 ? left : filter === 2 ? up : filter === 3 ? (left + up) >> 1 : paeth(left, up, corner);
      rgba[to + x] = data[from + 1 + x] + guess;
    }
  }
  return { width, height, rgba };
}

function paeth(left: number, up: number, corner: number) {
  const [a, b, c] = [Math.abs(up - corner), Math.abs(left - corner), Math.abs(left + up - 2 * corner)];
  return a <= b && a <= c ? left : b <= c ? up : corner;
}

function difference(a: Picture, b: Picture) {
  if (a.width !== b.width || a.height !== b.height) return 100;
  const off = (i: number) => Math.abs(a.rgba[i] - b.rgba[i]) > ALLOWED_STEP;
  let count = 0;
  for (let i = 0; i < a.rgba.length; i += 4) if (off(i) || off(i + 1) || off(i + 2)) count++;
  return (100 * count) / (a.width * a.height);
}
