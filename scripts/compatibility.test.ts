import { expect, test } from "bun:test";
import { join } from "node:path";
import { check, type Data, type Game, meets, page, reached, readme, type Report, STATES } from "./compatibility";

const report = (more: Partial<Report> = {}): Report => ({
  state: "in-game",
  kernel: "nand",
  console: "Trinity 17559",
  renderer: "card",
  date: "2027-01-01",
  version: "0.1.0",
  computer: "mine",
  reached: "The first street.",
  minutes: 5,
  ...more,
});
const game = (title: string, id: string, more: Partial<Game> = {}): Game => ({ title, id, report: [report()], ...more });
const data = (...games: Game[]): Data => ({
  state: Object.fromEntries(STATES.map((s) => [s, { name: `Name of ${s}`, test: `Test of ${s}` }])) as Data["state"],
  computer: { mine: "a computer" },
  game: games,
});

test("the list in the repository is complete and up to date", async () => {
  const root = join(import.meta.dir, "..");
  const text = async (path: string) => (await Bun.file(join(root, path)).text()).replaceAll("\r\n", "\n");
  const list = Bun.TOML.parse(await text("docs/compatibility.toml")) as Data;
  expect(check(list)).toEqual([]);
  expect(await text("docs/COMPATIBILITY.md")).toBe(page(list));
  expect(await text("README.md")).toBe(readme(await text("README.md"), list));
});

test("a good report has nothing wrong", () => {
  expect(check(data(game("A", "415607E6")))).toEqual([]);
});

test("a date needs its quotes", () => {
  const { date } = Bun.TOML.parse("date = 2027-01-31") as { date: string };
  expect(check(data(game("A", "415607E6", { report: [report({ date })] })))[0]).toContain('"2027-01-31"');
});

test("a script or a few minutes cannot prove that a game held up", () => {
  expect(check(data(game("A", "415607E6", { report: [report({ state: "held-up", minutes: 29 })] })))[0]).toContain("30 minutes");
  expect(check(data(game("A", "415607E6", { report: [report({ state: "held-up", minutes: 40, scripted: true })] })))[0]).toContain("script");
});

test("a game that got no further has to say why", () => {
  const stuck = report({ state: "intro" });
  expect(check(data(game("A", "415607E6", { report: [stuck] })))[0]).toContain("no further");
  expect(check(data(game("A", "415607E6", { report: [{ ...stuck, problems: ["Black after the logo."] }] })))).toEqual([]);
});

test("one entry for each game and one report for each kernel", () => {
  expect(check(data(game("A", "415607E6"), game("A", "415607E6")))[0]).toContain("there twice");
  expect(check(data(game("A", "415607E6", { report: [report(), report()] })))[0]).toContain("one kernel");
  expect(check(data(game("A", "415607E6", { report: [report(), report({ kernel: "update" })] })))).toEqual([]);
});

test("a game counts for every state up to its best one, but as not starting only if it does not", () => {
  const two = [report({ state: "menus", problems: ["Stops."] }), report({ kernel: "update" })];
  const all = data(game("A", "415607E6", { report: two }), game("B", "4D5307E6", { report: [report({ state: "nothing" })] }));
  expect(STATES.map((s) => reached(all, s))).toEqual([1, 1, 1, 1, 0, 0]);
});

test("a game without a report is not one we tried", () => {
  const all = data(game("A", "415607E6"), { title: "Untried", id: "4D5307E6" });
  expect(page(all)).not.toContain("Untried");
  expect(page(all)).toContain("1 of 1");
});

test("a scene keeps up with a console only in everything at once", () => {
  const target = { fps: 30, low: 25, source: "https://example.com" };
  expect(meets({ fps: 29.9, low: 24, gaps: 0 }, target)).toEqual([]);
  expect(meets({ fps: 28, low: 20, gaps: 3 }, target)).toEqual(["rate", "1% low", "sound"]);
});
