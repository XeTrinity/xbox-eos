// Tells from the reports of `xe-view --bench` whether one program is slower than another.

type Measure = { name: string; more: boolean; least: number; from: RegExp };

// `more` is whether more is better, and `least` the smallest difference that matters.
const MEASURES: Measure[] = [
  { name: "fps shown", more: true, least: 0.5, from: /^shown +\d+ +([\d.]+)/m },
  { name: "1% low, fps", more: true, least: 1, from: /^shown +\d+ +[\d.]+ +[\d.]+ms +([\d.]+)/m },
  { name: "console, ms", more: false, least: 0.3, from: /^a frame: console ([\d.]+) ms/m },
  { name: "drawing thread, ms", more: false, least: 0.3, from: /; drawing thread ([\d.]+) ms/ },
  { name: "submitting thread, ms", more: false, least: 0.3, from: /, submitting thread ([\d.]+) ms/ },
  { name: "graphics card, ms", more: false, least: 0.3, from: /, graphics card ([\d.]+) ms/ },
  { name: "sound ran out", more: false, least: 1, from: /, ran out (\d+) times/ },
  { name: "memory, GB", more: false, least: 0.1, from: /^memory: ([\d.]+) GB/m },
];
const ALLOWED_PERCENT = 2;
// How many standard errors two means of 2, 3, 4... runs each are apart by chance once in a hundred
// times: Student's t for 99%.
const CHANCE = [9.92, 4.6, 3.71, 3.36, 3.17, 3.05, 2.98];

const mean = (all: number[]) => all.reduce((sum, n) => sum + n, 0) / all.length;
const variance = (all: number[]) => all.reduce((sum, n) => sum + (n - mean(all)) ** 2, 0) / (all.length - 1);

export function measured(reports: string[]): { fps: number; low: number; gaps: number } | undefined {
  const middle = (name: string) => {
    const from = MEASURES.find((m) => m.name === name)!.from;
    const all = reports.map((r) => Number(r.match(from)?.[1])).sort((a, b) => a - b);
    return all.length ? mean([all[(all.length - 1) >> 1], all[all.length >> 1]]) : Number.NaN;
  };
  const [fps, low, gaps] = ["fps shown", "1% low, fps", "sound ran out"].map(middle);
  return [fps, low, gaps].some(Number.isNaN) ? undefined : { fps, low, gaps };
}

/** Runs of the same program differ, some games by a lot, so it takes two of each at least. */
export function compare(before: string[], now: string[]): { lines: string[]; slower: boolean } {
  const lines: string[] = [];
  let slower = false;
  for (const { name, more, least, from } of MEASURES) {
    // An older program does not report everything.
    const read = (reports: string[]) => reports.flatMap((r) => r.match(from)?.[1] ?? []).map(Number);
    const [was, is] = [read(before), read(now)];
    if (was.length < before.length || is.length < now.length) continue;
    const [a, b] = [mean(was), mean(is)];
    const step = b - a;
    const noise = Math.sqrt((variance(was) + variance(is)) / was.length) * CHANCE[Math.min(was.length, 8) - 2];
    const percent = (n: number) => (a ? (100 * n) / a : 0);
    const counts = Math.abs(step) > noise && Math.abs(step) >= least && Math.abs(step) * 100 >= a * ALLOWED_PERCENT;
    const worse = counts && step < 0 === more;
    slower ||= worse;
    const change = a ? `${step < 0 ? "" : "+"}${percent(step).toFixed(1)}%` : "";
    const verdict = counts ? (worse ? "WORSE" : "better") : `same, give or take ${a ? `${percent(noise).toFixed(1)}%` : noise.toFixed(1)}`;
    lines.push(`${name.padEnd(22)} ${a.toFixed(1).padStart(6)} -> ${b.toFixed(1).padStart(6)} ${change.padStart(7)}  ${verdict}`);
  }
  return { lines, slower };
}
