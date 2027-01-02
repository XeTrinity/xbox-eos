import { expect, test } from "bun:test";
import { compare, measured } from "./speed";

const report = (fps: number, console: number, more = "") =>
  `          frames     fps   median   1% low 0.1% low    worst  hitches
shown        425    ${fps}   19.8ms     28.5     27.0   37.1ms      132
speed 100.0%, sound 53 ms late (99% under 57, worst 58), ran out 0 times
a frame: console ${console} ms, of it 0.1 behind the drawing thread; drawing thread 7.2 ms${more}, graphics card 10.7 ms
`;
const runs = (...all: [fps: number, console: number][]) => all.map(([fps, console]) => report(fps, console));
const line = (lines: string[], name: string) => lines.find((l) => l.startsWith(name));

test("what takes longer in every run is worse", () => {
  const { lines, slower } = compare(runs([60, 10], [60, 10.2], [60, 10.1]), runs([60, 12], [60, 12.1], [60, 12.2]));
  expect(slower).toBe(true);
  expect(line(lines, "console")).toContain("WORSE");
  expect(line(lines, "graphics card")).toContain("same");
});

test("fewer pictures are worse, and more are better", () => {
  expect(compare(runs([60, 10], [60, 10]), runs([50, 10], [50, 10])).slower).toBe(true);
  const { lines, slower } = compare(runs([50, 10], [50, 10]), runs([60, 10], [60, 10]));
  expect(slower).toBe(false);
  expect(line(lines, "fps shown")).toContain("better");
});

test("a few uneven runs do not make it slower", () => {
  // Observed with a game that is never twice alike, where more runs then showed no difference.
  const { lines, slower } = compare(runs([48, 21], [47.8, 21], [47.3, 21]), runs([44.4, 21], [46.3, 21], [43.5, 21]));
  expect(slower).toBe(false);
  expect(line(lines, "fps shown")).toContain("same");
});

test("the middle run is what gets into the list", () => {
  expect(measured(runs([58, 10], [30, 10], [60, 10]))).toEqual({ fps: 58, low: 28.5, gaps: 0 });
  expect(measured(["it broke down"])).toBeUndefined();
});

test("with an even number of runs the middle is between two of them", () => {
  expect(measured(runs([30, 10], [27, 10], [28, 10], [30, 10]))?.fps).toBe(29);
});

test("what only one of them reports is left out", () => {
  const with_more = [report(60, 10, ", submitting thread 9.2 ms"), report(60, 10, ", submitting thread 9.2 ms")];
  const { lines } = compare(runs([60, 10], [60, 10]), with_more);
  expect(line(lines, "submitting")).toBeUndefined();
  expect(line(lines, "drawing thread")).toContain("same");
});
