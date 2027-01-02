# Working on xbox-eos

The rules for changes are in [AGENTS.md](../AGENTS.md).

## Build

Install [Rust](https://rustup.rs) and [Bun](https://bun.sh), then run `build.bat` on Windows or
`./build.sh` on Linux. They do this:

```
cd launcher
bun install
bun tauri build --no-bundle
```

This makes `launcher/src-tauri/target/release/xbox-eos`, the whole program. For work on the
emulator, `cargo build --release` in the project's folder is quicker. It makes the console's window
without the launcher (`target/release/xe-view`) and the command line (`target/release/xeos`).

For the launcher's page, `bun tauri dev` shows changes at once. A plain `cargo build` in
`launcher/src-tauri` makes a program that looks for that development server.

On Ubuntu 24.04, install these first. The second line is for running it:

```
sudo apt install build-essential pkg-config libasound2-dev libudev-dev libwebkit2gtk-4.1-dev
sudo apt install libxkbcommon-x11-0 mesa-vulkan-drivers pipewire-alsa
```

Choosing files also takes `xdg-desktop-portal` or `zenity`. WSL is good for building and the tests,
but Ubuntu's packages have no Vulkan driver for the graphics card there, and there is no sound.
Without a card, `xe-view` only starts the console with `--renderer software`.

## Layout

| Folder | What |
|---|---|
| `crates/xe-cpu`, `xe-jit` | PowerPC interpreter and recompiler |
| `crates/xe-gpu`, `xe-xma` | Graphics and XMA audio |
| `crates/xe-nand`, `xe-crypto` | NAND images and their decryption |
| `crates/xe-machine` | Devices, boot ROM stand-in, `hle.rs` |
| `crates/xe-kernel` | Our own kernel, for a console without a NAND dump ([more](#our-own-kernel)) |
| `crates/xe-boot` | What all programs share: the user's files, library, drives, settings |
| `crates/xe-view`, `xeos` | The console's window, and the command line |
| `crates/xe-probe` | Records what each thread did in the last seconds |
| `launcher` | Tauri and React, a workspace of its own. It has `xe-view` built in and runs itself again with `--console` to start it |

## Command line

Run from the project, both programs use its `user/` folder ([what goes in it](KEYS.md)).
`xeos help` and `xe-view --help` list all options.

```
target/release/xeos setup PATH... --to user    # find out what files are, and keep what is needed
target/release/xeos boot --lax --steps 7000000000 --frame out.png   # to the dashboard, no window
target/release/xe-view --hdd user/hdd.img --disc FILE.iso   # straight into the console
```

What is easy to get wrong:

- `xeos boot` stops at the first access to hardware that is not emulated, unless `--lax` is given.
  `xe-view` goes on, unless `--strict` is given.
- `xe-view` runs the six CPU threads side by side, `xeos boot` only with `--parallel`. Such a run
  does not repeat exactly. Use `--one-thread` in `xe-view` to look for a bug.
- With more than six logical processors, `xe-view` keeps real time: a slow host makes fewer
  pictures. With fewer, and in `xeos boot`, time goes by the instructions and everything slows down.
- `xeos boot` draws in software, `xe-view` on the graphics card. `--renderer` changes it.
- A saved state holds the console's memory, **keys included**, and fits only the drive contents it
  was saved with. `--hdd-scratch` leaves the drive's file as it is.
- `xe-view --bench SECONDS --warm SECONDS --out FILE` measures frame times. Add `--load` and `--pad`
  to play the same scene each time. It also tells how long the console, the threads that draw and
  submit and the graphics card worked for a frame: they work side by side, so the longest is the
  limit. With several host threads, the disc and the hard drive are read beside the console. With one, in
  `xeos`, for writing, for USB drives and for all files with our own kernel, they hold it up. Games that
  wait for the display show 60, 30 or 20 pictures a second, so compare these times, not only the rate. F3
  shows the same while you play.
- Shift+F3 writes the last 10 seconds to `recordings` in the `user/` folder, and `--record SECONDS` does
  so after that time. The Timeline page of the developer view (F12) shows what each thread did around a
  hitch, and [ui.perfetto.dev](https://ui.perfetto.dev) opens the file too. Start with the `.txt` beside it:
  it tells what each thread did, and what was unusual about the longest pictures. The graphics card is
  in it with `--record`, and otherwise only if F3 was on. Both files have only names and times, nothing
  out of the console. To see something new there, call `xe_probe::record` or `xe_probe::span`.

## Our own kernel

```
target/release/xe-view --update SystemUpdate.zip --hdd user/hdd.img
```

This starts the dashboard from Microsoft's
[system update for USB sticks](https://www.xbox.com/system-update-usb) alone. No NAND dump is needed,
and there is no boot chain and no hypervisor: `crates/xe-kernel` does what the console's kernel would,
and the update's programs run unchanged on the emulated processor.

The launcher downloads an update and keeps it in `updates` in the user's folder. The dashboard to start
is `update` in `settings.toml`, which `xe-view` follows too, unless `--nand` or `--update` is given. Without
one, `console` there is which of the user's own consoles starts (`crates/xe-boot/src/consoles.rs`).
Where the updates are on Microsoft's server and their SHA-256 are in `crates/xe-boot/src/updates.rs`.

- Programs on Microsoft's discs are encrypted with a key that is in no update. It is `DISCS` in
  `src/xex.rs`, the only key in the source.
- An update only has patches for two of the console's big fonts. They are whole in the NAND dump of any
  console, so the one in the user's folder, or `--nand FILE` beside `--update`, lends them. That takes
  no keys. Otherwise another font of the update stands in (`src/fonts.rs`). The notes tell which it was.
- Every processor stands still while the kernel runs on the host. What games call many thousand times
  a second is code for the console's processors instead (`src/calls/short.rs`). To find out why a game
  is slow, count its calls first.
- A function of the kernel that is missing stops the console and says its number. `xeos boot --update`
  repeats exactly, and prints what the kernel has to say at the end.
- What a function does comes from public descriptions and from what the real kernel answers, never
  from its code. Try the same program with a NAND dump to compare.
- The region is `region` in `settings.toml`, or `--region`. It decides which titles start, as
  [on a console](BOOT_LOG.md#region-trinity). By default it is `free`, which no real console is: every
  title starts. The console is one for North America, and turns into one for another region while a game
  or a disc in the dashboard needs that. So games that ask for the region get an answer that suits them.
- The console's own settings are in `console-settings.bin`, in the order and with the numbers of
  `ExGetXConfigSetting` (`src/settings.rs`). Unlike a real one, a new console has been through its first
  setup: it has the answers that fit its region, and this computer's time zone, if the dashboard knows one
  with the same time. `xeos` starts one without any. The launcher changes that file, or the one beside a NAND dump,
  while the console is off (`xe-boot/src/options.rs`). It has no copy of its own.
  [What is where](BOOT_LOG.md#what-a-user-sets-in-the-dashboard-17559).
- A saved state has the kernel's part and the machine's, and fits only the same region and the same files
  of the same version of the update: not the package alone if it was made with the whole update, nor the
  other way around. One made with the fonts of a dump needs them again; one made without them goes on
  without them. `state!` does not compile until each field is saved or named in `skip`. What happens after
  a program has waited is therefore data (`After` in `src/after.rs`), not a closure.
- The tests in `crates/xe-kernel/src/tests.rs` run small programs that call it, without any files.

These 6 functions are missing although the dashboard, its programs or one of 40 games name them. Of
those games only Dance Central 2 is known to call one, `XeKeysSetKey`, and stops there. xam, the
system's library, names about 60 more, and the kernel has some that no program tried here names; those
are not listed. The functions of xam that the 40 games import call 12 of them directly: for playing
online, for headsets, and `XexActivation...` for programs that have to be activated.

| Missing | Why |
|---|---|
| `XAudioBeginDigitalBypassMode`, `XAudioEndDigitalBypassMode`, `XAudioSubmitDigitalPacket` | there is no digital sound output they could send to |
| `XeKeysSetKey` | games put 16 bytes in keys 0xE0 to 0xE7 for `XeKeysAesCbc`, but the console changes them with a secret first (observed) |
| `XeKeysQwNeRsaPrvCrypt` | needs the private key of a console |
| `XexTitleHash` | its key is not known |

Four others only do a part: `XeKeysAesCbc` has two of the console's keys, `MicDeviceRequest` and
`RmcDeviceRequest` only say that nothing is connected, and 0x387, which only the betas 16091 to 16133 use,
takes a callback that is never called: nobody knows what for.

To write one, start a small program with a NAND dump, see what the real kernel answers, and take it
off this list.

## Checking dashboards

`bun scripts/dashboards.ts --updates DIR` starts dashboard 17559 without a window, goes to the next
tab, opens the guide, and compares the pictures with the right ones. DIR has Microsoft's updates.
`--groups` does one version of each group, `--all` every one that starts, and `--nand DIR` a console
of your own. [AGENTS.md](../AGENTS.md#check-your-work) says when to run which.

- **"Not compared":** there are no right pictures yet. Look at `target/dashboards/index.html`, then
  run it with `--keep`. Do the same after a change that is meant to look different.
- The pictures show Microsoft's graphics: never commit or upload them. They are in `user/test/dashboards`
  of the main checkout, and worktrees share them.
- Another graphics card or driver can draw a little differently: compare on one computer.
- It says nothing about sound, speed, games, the software renderer, code kept from an earlier run, the
  console window or what is behind the other tabs. The dashboards use no compressed textures, so a
  fault in those does not show either.

## Checking games

`bun scripts/games.ts` plays saved scenes of your games without a window. Each leaves one picture to
look at, with eight moments of the scene and its sound drawn below them, and is compared with how it
was. The start of the file has all options and tells how to describe a scene.

- **"As it was" does not mean right.** What was kept can have faults: look at the picture. Known ones
  are listed with the scene.
- **Wrong picture:** `--renderers` tells which draws differ between the two renderers. If both draw the
  fault, it is not the graphics card's part. [GRAPHICS.md](GRAPHICS.md) has harmless differences.
- **Slow, or sound that stutters:** `--speed` measures it in a window, and names what takes the time.
  `--against DIR` measures another checkout in turn, and tells what got worse by more than chance.
  "Same, give or take 5%" means that it cannot see less: add `--rounds`. The same code built in
  another folder can differ by 2%. The other runs say nothing about speed.
- `--speed` also tells whether a scene keeps up with a real console, if [the list of games](COMPATIBILITY.md#speed)
  has a target for it. To measure a game for that list, run its scene with `--speed` and put the numbers in
  `docs/compatibility.toml`.
- A change to timing moves what is in the pictures and the sound without being wrong. Look at both,
  then approve the new ones with `--keep`.
- It runs `target/release/xeos`, and `xe-view` for `--speed`: build them first.
- Worktrees share the scenes and the drive in `user/test`. Only one run at a time has the graphics card.
- Three games at a time fill 8 GB of graphics memory. With less, use `--jobs`.
- Installing something on the test drive makes its scenes useless. Make them again with `--make`.
- A scene also keeps what the version that saved it got wrong in memory. If a fix does not show, make
  the scene again before you look for another cause.

## Known gaps

- **CPU:** exact inexact flags (XX, FR, FI) and floating-point traps.
- **Kernel and devices:** digital audio, network, Kinect, and page protection (a store to a
  read-only page succeeds). A console that is turned off from the dashboard is off at once, without the
  mode in which it still downloads.
- **Graphics:** anisotropic filtering, patches (tessellation), and the gamma ramp and the reference levels
  on scan-out.
- **Mouse:** the menus are found by what they draw. That was checked with dashboards 9199, 12416, 12625,
  13599, 13604, 14719, 15574, 16202, 17511 and 17559. Pages with a layout of their own only have the
  buttons, such as the tabs in the network settings.
- **Cable:** a console with a NAND dump has a VGA cable. With HDMI the real kernel does not start, and
  we do not know what it waits for. The picture starts at 1280x720, and the dashboard's settings go up to 1080p.
- **Drives:** a hard drive can only be changed while the console is off. A real kernel does not notice one
  that comes or goes, and neither does ours. When a USB drive is pulled with a profile signed in from it
  and plugged in again, the storage settings show that profile's picture with our kernel, and an
  exclamation mark with a real one: ours keeps in memory only what it read out of packages, so more of
  that stays. Drives that the console formatted as a USB storage device, with its folder `Content` right
  on the FAT32 volume, cannot be looked into or filled outside of the console.
- **Our own kernel:** [6 functions](#our-own-kernel) are missing. It checks no signature of Microsoft:
  all count as good. Nor does it check whether a game is made for a newer system: the console would ask
  for an update, and here the game starts. "Play Now" on the page with a game's details asks for the disc
  of an installed game, although it is in the drive; the tile of the disc starts the game. It cannot be a
  console for Hong Kong, the rest of Asia or China, as sources contradict each other about their numbers:
  free of regions, it starts a disc only for China as one for North America. Discs only for Europe,
  Australia or Japan were not tried. The console always has an HDMI cable and a screen that takes any size
  without interlacing. Upper and lower case follow today's Unicode, where the console leaves letters alone
  that were added later. The dashboard starts with every system update from 16091 to 17559, betas included,
  and two or three games were tried with each of the twelve Microsoft still offers (16547 to 17559). Older
  updates [do not start](CONSOLES.md#microsofts-updates): a key or whole files are missing. Profiles made
  here have no signature of a real console. Nor can it read the profiles of one: the file with the account
  is locked with a key that all consoles share, and ours has zeros in its place.
- **Letters with our own kernel:** without [a NAND dump for its fonts](#our-own-kernel), Korean letters and
  many Chinese and Japanese ones are missing or have another shape, and so is most text if the update is
  only the package for the flash memory. Microsoft does not allow its fonts to be passed on
  ([font FAQ](https://learn.microsoft.com/typography/fonts/font-faq)). A free font such as Noto could
  stand in.
- **Changing the dashboard:** what is known to go wrong with a user's drives is in
  `crates/xe-boot/src/versions.rs`, and the warnings come from there. A dashboard counts as tried once it
  is in a group there. Put it there after its console signed in with a profile that both ends of the
  group had used, and showed its saves.
- **`xeos nand`:** does not decrypt CG.
- **Consoles:** the emulator has the devices of a slim Xbox 360 and supports 16 MB of flash or
  the Corona's 4 GB. See [which consoles and dashboards we tried](CONSOLES.md#what-we-tried).

## Releases

GitHub's computers have no real graphics card, so run the drawing tests on your own.

1. Set the same version in `Cargo.toml` and `launcher/src-tauri/Cargo.toml`, and build once so that
   both `Cargo.lock` files follow.
2. Start the `Release` workflow by hand on that commit. Try `xbox-eos.exe` on Windows and
   `xbox-eos.AppImage` on Linux.
3. Push a tag such as `v0.1.0` on the same commit. GitHub puts both downloads in a draft release.
   If either download is unavailable, it builds both again. Try the new builds before publishing.
4. Publish it. Do not hand out one built on your own computer: it has your folder names in it.

After a change to the libraries, install cargo-about
(`cargo install cargo-about --locked --version 0.9.3 --features cli`), run `bun scripts/licenses.ts`
and commit `THIRD-PARTY-LICENSES.txt`.

### The AppImage

The `AppImage` workflow makes it, or `bun scripts/appimage.ts` on Ubuntu 22.04, so that it runs on
that and everything later.

- It also needs `librsvg2-dev`, `patchelf`, `file` and `xdg-utils`. Use a container with little else:
  it takes in what it finds.
- If the script says that a package is missing in `scripts/system-libraries.txt`, look up its license
  and ask first.
- Give the AppImage full paths on the command line, since it starts in a folder of its own.
