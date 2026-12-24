import { join } from "node:path";

/** What the AppImage brings from Ubuntu, from system-libraries.txt. */
export async function systemLibraries() {
  const lines = (await Bun.file(join(import.meta.dir, "system-libraries.txt")).text()).split(/\r?\n/);
  return lines
    .filter((l) => l && !l.startsWith("#"))
    .flatMap((l) => {
      const at = l.indexOf(": ");
      return l.slice(at + 2).split(" ").map((name) => ({ name, license: l.slice(0, at) }));
    });
}
