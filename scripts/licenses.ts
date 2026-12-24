// Writes THIRD-PARTY-LICENSES.txt, which the launcher shows: bun scripts/licenses.ts
// Needed after a library was added, updated or removed. Needs cargo-about
// (cargo install cargo-about --locked --version 0.9.3).
import { rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { $ } from "bun";

const root = join(import.meta.dir, "..");
const launcher = join(root, "launcher");
$.cwd(root);

await $`bun install --frozen-lockfile`.cwd(launcher);
const { dependencies } = await Bun.file(join(launcher, "package.json")).json();
const page = Object.keys(dependencies).map(async (d) => {
  const at = join(launcher, "node_modules", d);
  const files = [...new Bun.Glob("{LICENSE,license}*").scanSync(at)].sort();
  if (!files.length) throw new Error(`${d} has no license file.`);
  const texts = await Promise.all(files.map((f) => Bun.file(join(at, f)).text()));
  return `${"=".repeat(80)}\n${d}\n\n${texts.join("\n\n")}\n`;
});

// The console is part of the launcher, so this covers both. Not from its output: in
// PowerShell cargo-about refuses to write there.
const list = join(tmpdir(), `xbox-eos-licenses-${process.pid}.txt`);
await $`cargo about generate --fail --locked -c about.toml -m launcher/src-tauri/Cargo.toml -o ${list} scripts/licenses.hbs`;
const program = await Bun.file(list).text();
await rm(list);

const text = [
  "xbox-eos contains the work of others, under these licenses.\n",
  "THE PROGRAM\n",
  program,
  "THE LAUNCHER'S PAGE\n",
  ...(await Promise.all(page)),
].join("\n");
await Bun.write(join(root, "THIRD-PARTY-LICENSES.txt"), text.replaceAll("\r\n", "\n"));
