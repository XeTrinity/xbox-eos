# xbox-eos

**Xbox Emulated OS**: an Xbox 360 emulator that runs your own console's system
software. Its bootloaders, hypervisor, kernel and dashboard run the way they do on
the hardware, instead of being imitated. Written in Rust.

You bring the files of a console you own. **This project has no keys, no Microsoft
code and no games**, and does not say where to download any.

## What works

- The dashboard, with sound, a controller, profiles and a hard drive. Tried with
  backups of a Corona with 16 MB, a Corona with 4 GB and a Trinity.
- These games, from dumps of their discs. Nobody has played any of them for long.

| Game | How far | Pictures per second | Known problems |
|---|---|---|---|
| Call of Duty 4 | First mission | 60 | Multiplayer matches were too slow when last tried |
| Grand Theft Auto: Episodes from Liberty City | In the open world in both episodes | 26 to 40 | Dips to about 20 |
| Halo: Reach | First mission, on foot | 30, its limit | Green bands in dark areas for a moment after some cuts |
| Skate 3 | In the open world | 59 | Its sound was not checked |

Measured over 12 seconds in one place in each game, on a GeForce RTX 2080.

Expect other games to have problems. There is no network and no Kinect.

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

The [guide](docs/GUIDE.md) has the controls, and what to know about games, hard drives and homebrew.

## Contributing

Help is welcome, most of all trying games and consoles. Start with
[CONTRIBUTING.md](CONTRIBUTING.md).

## Credits

What is known about this console was worked out by others. Thank you to:

- [Free60](https://free60.org), with libxenon, XeLL and the Linux port: the NAND, the
  boot process and the devices.
- [Xenia](https://github.com/xenia-project/xenia) and
  [Xenia Canary](https://github.com/xenia-canary/xenia-canary): the graphics processor,
  XMA audio and starting the processor.
- [InvoxiPlayGames](https://github.com/InvoxiPlayGames): the hypervisor's keys, and how
  controllers prove themselves.
- [TEIR1plus2](https://github.com/TEIR1plus2/Xbox-Reversing): the first bootloaders.
- [FFmpeg](https://ffmpeg.org): the WMA Pro format and its tables, which XMA builds on.

Where the code relies on one source in particular, it says so there. None of these
projects is involved in xbox-eos or endorses it.

## License

[GPL-3.0-or-later](LICENSE). The libraries in the download keep their own licenses, listed
in [THIRD-PARTY-LICENSES.txt](THIRD-PARTY-LICENSES.txt).

Xbox and Xbox 360 are trademarks of Microsoft, which has nothing to do with this project.
