# Xbox Emulated OS

A Xbox 360 emulator that runs the console's real system software. Written in Rust.
There are two ways to start it:

- **From the files of a console you own.** Its bootloaders, hypervisor, kernel and dashboard
  run the way they do on the hardware, instead of being imitated.
- **From Microsoft's system update.** The launcher downloads it from Microsoft, and you need no
  console. The dashboard is the real one, and the kernel below it is ours.

**This project has no Microsoft code and no games**, and does not say where to get games. Play the
ones you own. It has one key, the same in every Xbox 360, which opens the programs on game discs. It
has none that belongs to a single console.

> [!WARNING]
> Profiles and saves made with Microsoft's system update are for this emulator only. A real Xbox 360
> takes them for corrupted, because no real console signed them.

## What it is meant to be

- **The console is a real Xbox 360,** as closely as we can make it. We add nothing to the dashboard or
  to games.
- **What we add is around it:** the launcher, a mouse and keyboard, quick saves, speed.
- **Mods and homebrew are up to you.** They are off unless you want them, and load as on a modified
  console. Some homebrew starts already, mods are planned.

Dashboard 2.0.17559.0, the newest, has full support. For older ones we make sure of
[the basics](docs/CONSOLES.md#what-we-support).

## What works

- The dashboard, with sound, a controller, profiles, a hard drive and USB drives.
  We tried ten dashboard versions on a Trinity with 16 MB, a Corona with 16 MB and a Corona
  with 4 GB. [Which ones worked and which ones still need testing](docs/CONSOLES.md).
- The dashboard from any of the twelve system updates Microsoft still offers.
- These games, from dumps of their discs and with the files of a console. Nobody has played any of them for long.

| Game | How far | Pictures per second | Known problems |
|---|---|---|---|
| Call of Duty 4 | First mission | 60 | Multiplayer matches were too slow when last tried |
| Call of Duty: Modern Warfare 3 | First mission, on foot | 57 | Short stutters the first time something is drawn |
| Call of Duty: Black Ops II | First mission, on foot | 59 | Short stutters, mostly where something is drawn for the first time |
| Grand Theft Auto: Episodes from Liberty City | In the open world in both episodes | 26 to 40 | Dips to about 20 |
| Halo 3 | First mission, on foot | 30, its limit | Short stutters the first time something is drawn |
| Halo 3: ODST | In the drop pod, first mission | 30, its limit | Nobody has walked around in it yet |
| Halo: Reach | First mission, on foot | 30, its limit, but 24 in the flight there | Green bands in dark areas for a moment after some cuts |
| Halo 4 | First mission, on foot | About 18 | Too slow, and a few patches of floor stay dark |
| Skate 3 | In the open world | 59 | Its sound was measured, but nobody has listened to it yet |
| SpongeBob's Truth or Square | First level, on foot | 60 | |

Measured over 10 to 12 seconds in one place in each game, on a GeForce RTX 2080.

Expect other games to have problems. There is no network and no Kinect.

## Get started

You need 64-bit Windows 10 or 11 or x86-64 Linux, a processor from about 2015 or later, and a graphics
card with a current driver for Vulkan or Direct3D 12.

Get your download from [Releases](https://github.com/XeTrinity/xbox-eos/releases) or [build it yourself](docs/DEVELOPMENT.md#build).

- **Windows** — Open `xbox-eos.exe`. Windows may warn you because the program is unsigned.
- **Linux** — In the download folder, run `chmod +x xbox-eos.AppImage` and then `./xbox-eos.AppImage`.
  If FUSE is unavailable, run `./xbox-eos.AppImage --appimage-extract-and-run` instead.

1. **Set up your console** on the console setup page. Either press "Download from Microsoft", and you
   are done. Or choose "Custom NAND" and drop the files of your console there. You need a
   NAND backup, the CPU key and the 1BL key, and for games the security value:
   [where to get them](docs/KEYS.md). The page says if something is missing.
2. **Press Turn on**, at the bottom left, to start the console. If it has no drive to save on, you are
   asked for a hard drive: choose its size and where its file goes. Plug in a gamepad, or use the keyboard:
   arrow keys to move, Enter for A, Backspace for B.
3. **Add games.** Choose the folder with dumps of your discs and press Play on one.

The [guide](docs/GUIDE.md) has the controls, and what to know about games, drives and homebrew.

## Contributing

Help is welcome, most of all trying games and consoles. Start with
[CONTRIBUTING.md](CONTRIBUTING.md).

## Credits

- [Free60](https://free60.org), with libxenon, XeLL and the Linux port: the NAND, the
  boot process and the devices.
- [Xenia](https://github.com/xenia-project/xenia) and
  [Xenia Canary](https://github.com/xenia-canary/xenia-canary): the graphics processor,
  XMA audio and starting the processor.
- [InvoxiPlayGames](https://github.com/InvoxiPlayGames): the hypervisor's keys, and how
  controllers prove themselves.
- [TEIR1plus2](https://github.com/TEIR1plus2/Xbox-Reversing): the first bootloaders.
- [FFmpeg](https://ffmpeg.org): the WMA Pro format and its tables, which XMA builds on.

## License

[GPL-3.0-or-later](LICENSE). The libraries in the download keep their own licenses, listed
in [THIRD-PARTY-LICENSES.txt](THIRD-PARTY-LICENSES.txt).

Xbox and Xbox 360 are trademarks of Microsoft, which has nothing to do with this project.
