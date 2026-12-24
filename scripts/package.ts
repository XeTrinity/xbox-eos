// Makes the download for Windows: bun scripts/package.ts
// With --licenses FILE it only writes the licenses of what the programs contain, on any
// system. With --from DIR it takes the programs and that file from there.
// Needs cargo-about (https://github.com/EmbarkStudios/cargo-about).
import { cp, mkdir, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { $ } from "bun";

const [option, path, ...rest] = process.argv.slice(2);
if (rest.length || (option && (!path || !["--from", "--licenses"].includes(option)))) {
  throw new Error("Usage: bun scripts/package.ts [--from DIR | --licenses FILE]");
}
const from = option === "--from" ? path : undefined;
if (option !== "--licenses" && process.platform !== "win32") throw new Error("This makes the download for Windows, on Windows.");

const root = join(import.meta.dir, "..");
const launcher = join(root, "launcher");
$.cwd(root);

const versionIn = async (manifest: string) => {
  const { package: p, workspace: w } = Bun.TOML.parse(await Bun.file(join(root, manifest)).text()) as any;
  return (w?.package ?? p).version as string;
};
const version = await versionIn("Cargo.toml");
if ((await versionIn("launcher/src-tauri/Cargo.toml")) !== version) throw new Error("The launcher and the emulator have different versions.");
const tag = process.env.GITHUB_REF_TYPE === "tag" ? process.env.GITHUB_REF_NAME : undefined;
if (tag && tag !== `v${version}`) throw new Error(`The tag is ${tag}, but Cargo.toml says ${version}.`);

const licensesOf = async (manifest: string) => {
  // Not from its output: in PowerShell cargo-about refuses to write there.
  const list = join(tmpdir(), `xbox-eos-licenses-${crypto.randomUUID()}.txt`);
  await $`cargo about generate --fail --locked -c about.toml -m ${manifest} -o ${list} scripts/licenses.hbs`;
  const text = await Bun.file(list).text();
  await rm(list);
  return text;
};

const writeLicenses = async (file: string) => {
  const [consoleLicenses, launcherLicenses] = await Promise.all(
    ["crates/xe-view/Cargo.toml", "launcher/src-tauri/Cargo.toml"].map(licensesOf),
  );
  const { dependencies } = await Bun.file(join(launcher, "package.json")).json();
  const page = Object.keys(dependencies).map(async (d) => {
    const at = join(launcher, "node_modules", d);
    const files = [...new Bun.Glob("{LICENSE,license}*").scanSync(at)].sort();
    if (!files.length) throw new Error(`${d} has no license file.`);
    const texts = await Promise.all(files.map((f) => Bun.file(join(at, f)).text()));
    return `${"=".repeat(80)}\n${d}\n\n${texts.join("\n\n")}\n`;
  });
  await Bun.write(
    file,
    [
      "xbox-eos contains the work of others, under these licenses.\n",
      "THE CONSOLE\n",
      consoleLicenses,
      "THE LAUNCHER\n",
      launcherLicenses,
      "THE LAUNCHER'S PAGE\n",
      ...(await Promise.all(page)),
    ].join("\n"),
  );
};

if (!from) await $`bun install --frozen-lockfile`.cwd(launcher);
if (option === "--licenses") {
  await writeLicenses(path);
  process.exit();
}
if (!from) {
  await $`cargo build --profile dist -p xe-view --locked`;
  await $`bun tauri build --no-bundle -- --locked`.cwd(launcher);
}

const name = `xbox-eos-${version}-windows-x64`;
const out = join(root, "target/package");
const dir = join(out, name);
await rm(out, { recursive: true, force: true });
await mkdir(dir, { recursive: true });
await cp(join(from ?? join(launcher, "src-tauri/target/release"), "xbox-eos.exe"), join(dir, "xbox-eos.exe"));
await cp(join(from ?? join(root, "target/dist"), "xe-view.exe"), join(dir, "xe-view.exe"));
await cp(join(root, "LICENSE"), join(dir, "LICENSE.txt"));
const list = join(dir, "THIRD-PARTY-LICENSES.txt");
await (from ? cp(join(from, "THIRD-PARTY-LICENSES.txt"), list) : writeLicenses(list));
await Bun.write(
  join(dir, "README.txt"),
  `xbox-eos ${version}

Open xbox-eos.exe and set up your console there. Keep both programs in one folder.
You need the files of a console you own; none are included.

Help, and the source code of this version:
https://github.com/XeTrinity/xbox-eos/tree/v${version}

License: GPL-3.0-or-later, see LICENSE.txt
`.replaceAll("\n", "\r\n"),
);

const zip = `${name}.zip`;
// Windows' own tar writes zip files; the one that comes with Git does not.
await $`${process.env.SystemRoot}/System32/tar.exe -a -cf ${zip} ${name}`.cwd(out);
const sum = new Bun.CryptoHasher("sha256").update(await Bun.file(join(out, zip)).arrayBuffer()).digest("hex");
await Bun.write(join(out, `${zip}.sha256`), `${sum}  ${zip}\n`);
console.log(join(out, zip));
