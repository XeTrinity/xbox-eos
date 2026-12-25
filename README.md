# xbox-eos

**Xbox Emulated OS**: an Xbox 360 emulator that runs your own console's system
software. Its bootloaders, hypervisor, kernel and dashboard run the way they do on
the hardware, instead of being imitated. Written in Rust.

You bring the files of a console you own. **This project has no keys, no Microsoft
code and no games**, and does not say where to download any.

## What works

- The dashboard, with sound, a controller, profiles and a hard drive. Tried with
  backups of a Corona with 16 MB, a Corona with 4 GB and a Trinity.
- Call of Duty 4, from a dump of its disc, into the first mission at about full
  speed on a fast computer.
- Halo: Reach, Skate 3 and Grand Theft Auto: Episodes from Liberty City, from dumps of
  their discs, into the game. On a fast computer they run at the right speed; Grand
  Theft Auto drops to about 20 pictures per second at times.

Expect other games to have problems. There is no network and no Kinect. The
[roadmap](docs/ROADMAP.md) has the details.

## Get started

You need 64-bit Windows 10 or 11, a processor from about 2015 or later, and a graphics
card with a current driver for Vulkan or Direct3D 12.

Download `xbox-eos.exe` from [Releases](https://github.com/XeTrinity/xbox-eos/releases)
and open it. Windows may warn about it, because the program is not signed. You can also [build it yourself](docs/DEVELOPMENT.md#build).

1. **Set up your console.** Drop or select your console's NAND files on the
   console setup page. It says if something is missing, and is done once all is there.
   You need a NAND backup, the fuses and the 1BL key, and for games the security
   value: [where to get them](docs/KEYS.md).
2. **Press Turn on**, at the bottom left, to start the console. Plug in a gamepad, or use the keyboard:
   arrow keys to move, Enter for A, Backspace for B.
3. **Add games.** Choose the folder with dumps of your discs and press Play on one.
   When the dashboard is there, press A.

Everything stays on your computer. Treat the folder with your console's files, saved
states included, like your keys.

The [guide](docs/GUIDE.md) has all controls, quick saves, games, hard drives and how
to take it with you.

## Contributing

Help is welcome, most of all trying games and consoles. Start with
[CONTRIBUTING.md](CONTRIBUTING.md).

## Credits

What is known about this console was worked out by others. Thank you to:

- [Free60](https://free60.org) with [libxenon](https://github.com/Free60Project/libxenon),
  [XeLL](https://github.com/Free60Project/xell-reloaded) and the
  [Linux port](https://github.com/Free60Project/linux-kernel-xbox360): the NAND, the
  boot process and the devices.
- [Xenia](https://github.com/xenia-project/xenia),
  [Xenia Canary](https://github.com/xenia-canary/xenia-canary) and
  [xell-rs](https://github.com/xenia-project/xell-rs): the graphics processor, XMA
  audio and starting the processor.
- [InvoxiPlayGames](https://github.com/InvoxiPlayGames):
  [research notes](https://github.com/InvoxiPlayGames/x360-research) on the hypervisor's
  keys, and [libxsm3](https://github.com/InvoxiPlayGames/libxsm3) on how controllers
  prove themselves.
- [TEIR1plus2](https://github.com/TEIR1plus2/Xbox-Reversing): the first bootloaders.
- [powerpc-rs](https://github.com/encounter/powerpc-rs): how VMX128 instructions are encoded.
- [FFmpeg](https://ffmpeg.org): the WMA Pro format and its tables, which XMA builds on.
- [redumper](https://github.com/superg/redumper) and
  [OmniDrive](https://github.com/RibShark/OmniDrive): reading game discs, and what is on them.
- [J-Runner](https://github.com/Octal450/J-Runner-with-Extras): the backups that setup reads.

It is built with [Cranelift](https://cranelift.dev), [wgpu](https://wgpu.rs),
[egui](https://github.com/emilk/egui), [Tauri](https://tauri.app),
[React](https://react.dev), [Base UI](https://base-ui.com),
[Lucide](https://lucide.dev) and [Geist](https://github.com/vercel/geist-font), and the
many Rust crates named in `Cargo.toml`.

None of these projects is involved in xbox-eos or endorses it.

## License

[GPL-3.0-or-later](LICENSE). Xbox and Xbox 360 are trademarks of Microsoft, which has nothing to
do with this project.
