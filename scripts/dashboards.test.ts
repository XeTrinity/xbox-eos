import { expect, test } from "bun:test";
import { judge, moments, NAND, off, stopped, UPDATE, versions } from "./dashboards";

const picture = (...pixels: number[]) => ({ width: pixels.length, height: 1, rgba: new Uint8Array(pixels.flatMap((p) => [p, p, p, 255])) });
const still = (...pixels: number[]) => ({ before: picture(...pixels), last: picture(...pixels) });
const HOME = [10, 20, 30];
const TAB = [10, 20, 90];
const GUIDE = [10, 80, 90];
const kept = [picture(...HOME), picture(...TAB), picture(...GUIDE)];
const none = [undefined, undefined, undefined];

test("the version is in the name of the folder or of the file", () => {
  const files = ["17559/SystemUpdate_17559_USB.zip", "12416/20124160_BETA.zip", "17489.zip", "readme 17502.txt", "Prototypes/16203.zip"];
  expect([...versions(files)]).toEqual([
    [12416, "12416/20124160_BETA.zip"],
    [17489, "17489.zip"],
    [17559, "17559/SystemUpdate_17559_USB.zip"],
  ]);
});

test("of several files for a version, the one for USB sticks is used, and a package alone last", () => {
  const of = (...files: string[]) => versions(files.map((f) => `16197/${f}`)).get(16197);
  expect(of("su123.bin", "Update_CD.zip", "Update_USB.zip", "2.0.16197.0-full.zip")).toBe("16197/Update_USB.zip");
  expect(of("su123.bin", "Update_CD.zip", "2.0.16197.0-full.zip")).toBe("16197/2.0.16197.0-full.zip");
  expect(of("su123.bin", "Update_CD.zip")).toBe("16197/Update_CD.zip");
  expect(of("su123.bin")).toBe("16197/su123.bin");
});

test("only the step limit is a good end", () => {
  expect(stopped("ran 5 instructions\nSTOPPED: step limit\r\n\n-- boot stages", "", 0)).toBeUndefined();
  expect(stopped("STOPPED: every thread suspended, nothing set to wake one\n", "", 0)).toStartWith("every thread suspended");
  expect(stopped("", "note: something\nerror: no such file\n", 1)).toBe("no such file");
  expect(stopped("STOPPED: step limit\n", "thread 'main' panicked", 101)).toContain("panicked");
  expect(stopped("", "", 0)).toBe("ended with 0");
});

test("the pictures that are looked at are from before the next button", () => {
  for (const plan of [UPDATE, NAND]) {
    const until = [plan.rb, plan.guide, plan.end];
    let earlier = 0;
    for (const [n, [before, last]] of moments(plan).entries()) {
      expect(last * plan.every).toBeLessThan(until[n]);
      expect(before * plan.every).toBeGreaterThan(earlier);
      earlier = until[n];
    }
  }
  expect(moments({ every: 100, rb: 300, guide: 500, end: 701 })).toEqual([[1, 2], [3, 4], [6, 7]]);
});

test("the same pictures are good, and rounding does not matter", () => {
  expect(judge(17559, undefined, [still(...HOME), still(...TAB), still(...GUIDE)], kept).state).toBe("good");
  expect(judge(17559, undefined, [still(11, 20, 30), still(...TAB), still(10, 79, 90)], kept).state).toBe("good");
});

test("one other pixel is told, with its step", () => {
  const { state, why } = judge(17559, undefined, [still(...HOME), still(10, 25, 90), still(...GUIDE)], kept);
  expect(state).toBe("different");
  expect(why).toBe("tab (1 pixels)");
  expect(off(picture(1, 2), picture(1, 2, 3))).toBe(Infinity);
});

test("without earlier pictures it is not called good", () => {
  expect(judge(17559, undefined, [still(...HOME), still(...TAB), still(...GUIDE)], none).state).toBe("new");
  expect(judge(17559, undefined, [still(...HOME), still(...TAB), still(...GUIDE)], [kept[0], kept[1], undefined]).state).toBe("new");
});

test("a dashboard that does not answer, moves on or shows nothing has failed", () => {
  const why = (...shots: Parameters<typeof judge>[2]) => {
    const verdict = judge(17559, undefined, shots, kept);
    expect(verdict.state).toBe("failed");
    return verdict.why;
  };
  expect(why(still(...HOME), still(...HOME), still(...GUIDE))).toContain("RB");
  expect(why(still(...HOME), still(...TAB), still(...TAB))).toContain("guide");
  expect(why(still(...HOME), { before: picture(...HOME), last: picture(...TAB) }, still(...GUIDE))).toContain('still at the step "tab"');
  expect(why({}, still(...TAB), still(...GUIDE))).toContain('no picture at the step "home"');
});

test("only an update that is known not to start may stop", () => {
  const why = "the system library (xam.xex) of this update is encrypted with a key that xbox-eos does not have";
  expect(judge(15574, why, [{}, {}, {}], none)).toEqual({ state: "cannot start", why });
  expect(judge(15574, "thread 'main' panicked", [{}, {}, {}], none).state).toBe("failed");
  expect(judge(16091, why, [{}, {}, {}], none)).toEqual({ state: "failed", why });
  expect(judge(undefined, why, [{}, {}, {}], none)).toEqual({ state: "failed", why });
});
