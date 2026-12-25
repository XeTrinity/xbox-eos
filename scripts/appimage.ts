// Makes the download for Linux: bun scripts/appimage.ts
// Has to run on Ubuntu 22.04: programs only work with the C library they were built
// with or a later one, and what the AppImage brings comes from the system it is made on.
import { chmod, cp, mkdir, readdir, realpath, rm } from "node:fs/promises";
import { basename, join } from "node:path";
import { $ } from "bun";
import { systemLibraries } from "./system-libraries";

const root = join(import.meta.dir, "..");
const launcher = join(root, "launcher");
const target = join(launcher, "src-tauri/target");
const texts = join(target, "appimage-licenses");
const allowed = new Set((await systemLibraries()).map((l) => l.name));

// Which package each file of the system is from.
const owners = new Map<string, [owner: string, path: string][]>();
const lists = "/var/lib/dpkg/info";
for (const list of await readdir(lists)) {
  if (!list.endsWith(".list")) continue;
  const owner = list.slice(0, -5).split(":")[0];
  for (const path of (await Bun.file(join(lists, list)).text()).split("\n")) {
    const name = basename(path);
    owners.set(name, [...(owners.get(name) ?? []), [owner, path]]);
  }
}

// The texts, and where the source of exactly these versions is.
await rm(texts, { recursive: true, force: true });
await mkdir(texts, { recursive: true });
await cp("/usr/share/common-licenses", join(texts, "common-licenses"), { recursive: true, dereference: true });
let sources = "The source of the libraries that are from Ubuntu, in the versions that are in here:\n\n";
for (const name of allowed) {
  await cp(await realpath(`/usr/share/doc/${name}/copyright`), join(texts, `${name}.txt`));
  const [source, version] = (await $`dpkg-query -W -f ${"${source:Package} ${source:Version}\\n"} ${name}`.text()).split("\n")[0].split(" ");
  sources += `${name}: https://launchpad.net/ubuntu/+source/${source}/${version}\n`;
}
await Bun.write(join(texts, "SOURCES.txt"), sources);

const wrapper = join(target, "appimage-system.sh");
await cp(join(import.meta.dir, "appimage-system.sh"), wrapper);
await chmod(wrapper, 0o755);

const files = {
  "/usr/share/licenses/xbox-eos": "target/appimage-licenses",
  "/usr/bin/xdg-open": "target/appimage-system.sh",
  "/usr/bin/zenity": "target/appimage-system.sh",
};
const config = JSON.stringify({ bundle: { linux: { appimage: { files } } } });
// What an earlier version left there would count as made now.
const made = join(target, "dist/bundle/appimage");
await rm(made, { recursive: true, force: true });
await $`bun install --frozen-lockfile`.cwd(launcher);
await $`bun tauri build --bundles appimage --config ${config} -- --locked --profile dist`
  .cwd(launcher)
  .env({ ...process.env, APPIMAGE_EXTRACT_AND_RUN: "1" });

// Everything in it has to be from a package whose license is allowed.
const inside = join(made, "xbox-eos.AppDir/usr");
const ours =
  /^(bin\/(xbox-eos|xdg-open|zenity)|share\/(licenses|doc)\/.*|share\/(applications|icons)\/(.*\/)?xbox-eos\.(desktop|png)|.*\/(gschemas\.compiled|[a-z]+\.cache))$/;
const resolve = (path: string) => realpath(path).catch(() => undefined);
const unknown = new Set<string>();
for (const path of new Bun.Glob("**/*").scanSync({ cwd: inside, followSymlinks: false })) {
  if (ours.test(path)) continue;
  // The bundler changes libraries and where they are, so only the name tells what it is.
  // Packages for building have links to the libraries of others.
  const from = new Set<string>();
  for (const [, p] of owners.get(basename(path)) ?? []) {
    const real = await resolve(p);
    if (!real) continue;
    for (const [owner, q] of owners.get(basename(real)) ?? []) if ((await resolve(q)) === real) from.add(owner);
  }
  if (!from.size || [...from].some((n) => !allowed.has(n))) unknown.add(`${path} (${[...from].join(", ") || "from no package"})`);
}
if (unknown.size) throw new Error(`Not in scripts/system-libraries.txt:\n${[...unknown].join("\n")}`);

const file = (await readdir(made)).find((f) => f.endsWith(".AppImage"));
if (!file) throw new Error("There is no AppImage.");
await cp(join(made, file), join(target, "dist/xbox-eos.AppImage"));
console.log(join(target, "dist/xbox-eos.AppImage"));
