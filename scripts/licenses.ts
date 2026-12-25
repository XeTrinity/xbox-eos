// Writes THIRD-PARTY-LICENSES.txt, which the launcher shows: bun scripts/licenses.ts
// Needed after a library was added, updated or removed. Needs cargo-about
// (cargo install cargo-about --locked --version 0.9.3 --features cli).
import { existsSync } from "node:fs";
import { rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { $ } from "bun";
import { systemLibraries } from "./system-libraries";

const root = join(import.meta.dir, "..");
const launcher = join(root, "launcher");
$.cwd(root);

type Found = { license: string; text: string; libraries: string[] };

// The console is part of the launcher, so this covers both. Not from its output: in
// PowerShell cargo-about refuses to write there.
const list = join(tmpdir(), `xbox-eos-licenses-${process.pid}.json`);
await $`cargo about generate --fail --locked -c about.toml -m launcher/src-tauri/Cargo.toml --format json -o ${list}`;
const about = await Bun.file(list).json();
await rm(list);
const found: Found[] = [];
const names = new Map<string, string>();
for (const l of about.licenses) {
  names.set(l.id, l.name);
  // A crate without a source is one of ours, under the LICENSE the launcher shows first.
  const libraries = l.used_by
    .filter((u: any) => u.crate.source)
    .map((u: any) => `${u.crate.name} ${u.crate.version}${u.crate.repository ? `  ${u.crate.repository}` : ""}`);
  if (libraries.length) found.push({ license: l.id, text: l.text, libraries });
}

await $`bun install --frozen-lockfile`.cwd(launcher);
const seen = new Set<string>();
async function walk(from: string, name: string) {
  let at = from;
  while (!existsSync(join(at, "node_modules", name, "package.json"))) {
    if (at === launcher) throw new Error(`${name} is not installed.`);
    at = dirname(at);
  }
  at = join(at, "node_modules", name);
  const about = await Bun.file(join(at, "package.json")).json();
  const library = `${name} ${about.version}`;
  if (seen.has(library)) return;
  seen.add(library);
  const files = [...new Bun.Glob("{LICENSE,LICENCE,license,licence}*").scanSync(at)].sort();
  if (!files.length) throw new Error(`${name} has no license file.`);
  const texts = await Promise.all(files.map((f) => Bun.file(join(at, f)).text()));
  found.push({ license: String(about.license), text: texts.join("\n\n"), libraries: [library] });
  for (const d of Object.keys(about.dependencies ?? {}).sort()) await walk(at, d);
}
const { dependencies } = await Bun.file(join(launcher, "package.json")).json();
for (const d of Object.keys(dependencies).sort()) await walk(launcher, d);

// Most libraries share their terms and differ only in who holds the copyright. Such
// terms are printed once, below every notice that came with them. A notice is a line
// above the terms that starts with "Copyright" and names someone. All else has to be
// the same, or the text is printed in full on its own.
const title = /^\s*(The )?(MIT|ISC) License( \(MIT\))?\s*$/i;
const notice = /^\s*(Copyright\b|©)(?!.*(yyyy|<year>|<owner>|<copyright holders>))/;
const groups = new Map<string, { license: string; terms: string; notices: Map<string, string[]> }>();
for (const { license, text, libraries } of found) {
  const lines = text.replaceAll("\r\n", "\n").replace(/^(\s*\n)+/, "").split("\n");
  if (title.test(lines[0])) lines.shift();
  const notices: string[] = [];
  while (lines.length && (!lines[0].trim() || notice.test(lines[0]))) {
    const line = lines.shift()!.trim();
    if (line) notices.push(line);
  }
  const terms = lines.join("\n").trimEnd();
  const key = `${license}\n${terms.trim().replace(/\s+/g, " ")}`;
  const group = groups.get(key) ?? { license, terms, notices: new Map() };
  groups.set(key, group);
  const who = notices.join("\n");
  group.notices.set(who, [...(group.notices.get(who) ?? []), ...libraries]);
}

const out = ["xbox-eos contains the work of others, under these licenses.\n"];
for (const { license, terms, notices } of groups.values()) {
  out.push("=".repeat(80), `${names.get(license) ?? license}, for:`);
  for (const [who, libraries] of notices) {
    out.push(...libraries.map((l) => `  ${l}`));
    if (who) out.push(...who.split("\n").map((l) => `      ${l}`));
  }
  out.push("", terms, "", "");
}

const tools = await Bun.file(join(import.meta.dir, "appimage-tools.txt")).text();
const system = Map.groupBy(await systemLibraries(), (l) => l.license);
out.push(
  "THE APPIMAGE FOR LINUX\n",
  "It brings these packages of Ubuntu. Their full license texts, and links to their",
  "source, are in the AppImage in usr/share/licenses/xbox-eos: --appimage-extract",
  "unpacks it. You may replace them and run the program from the unpacked folder.\n",
  ...[...system].map(([license, l]) => `${license}\n${l.map((l) => `  ${l.name}\n`).join("")}`),
  tools,
);
await Bun.write(join(root, "THIRD-PARTY-LICENSES.txt"), out.join("\n").replaceAll("\r\n", "\n"));
