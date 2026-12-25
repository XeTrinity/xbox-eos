# Using xbox-eos

## Controls

A gamepad works as soon as it is plugged in. On the keyboard:

| Console | Keys | | Console | Keys |
|---|---|---|---|---|
| A, B | Enter or Space, Backspace | | Left stick | W A S D, F to click |
| X, Y | X, Y | | Right stick | I J K L, H to click |
| Start, Back | Tab, ` | | Bumpers | Q, O |
| D-pad | Arrow keys | | Triggers | E, U |

You can change these on the settings page, before you start the console.

| Key | |
|---|---|
| Esc, or move the mouse | Bar with pause, restart, disc, volume and off. After Esc it stays until you press Esc again |
| F5, F9 | Quick save, quick load: one for each disc |
| F8 | Pause |
| F11 | Full screen |
| F3 | Frame times |
| F12 | Developer view |

A quick save only works while the hard drive is as it was. Once the console has
written to it, for example because the game saved, older quick saves are refused.

The first time a game does something it can stutter, or an object can be missing for a
few frames, while its code and shaders are translated. They are kept for the next time.

## Games

Add the folder with your disc images, then press Play on one. When the dashboard is
there, press A to start the game. An image that cannot work says why.

- An `.iso` can be of the whole disc or only of the game's part. One made from a
  download instead of a disc is marked "Download": a normal console does not start it.
- Games need the [security value](KEYS.md#security_value) of your console.
- A real console checks that a disc is genuine. If your dump has the disc's security
  sector, put it next to the image under the same name, with `.security` or `.ss`, and
  that check runs. Without one, the emulator makes one up and has it accepted.
- Many discs have their name and picture encrypted. The library learns them the first
  time the game runs. For a better cover, right-click the game and choose a picture.

## Your console

The console setup page shows which console it is, with its dashboard version and region,
and the files it runs from. You can switch to another console or remove it there. Nothing
is deleted: the files stay in your `user` folder, with `-old-1` in their names.

The buttons to turn it on and off, pause and restart are at the bottom left of every page.

## Hard drives

Setting up a console gives it an empty hard drive. On the hard drives page you can make
others, in any folder, connect one to the console, remove those you
do not want on the list (the file stays), copy files out, and install packages: games,
demos and add-ons as a console's drive has them (with their `.data` folder, if there is
one), or as an `.xcp`.

A drive is a file that grows with what is on it. Only drives made here can be used, so
that a dump of a real one is never written to. On Windows it has to be on a disk with
NTFS.

The console decides whether a package may be played. A purchased game starts only on the
console or with the profile that bought it. An `.xcp` straight from Microsoft's servers
names no buyer: the console lists it but does not start it.

## XeLL and homebrew

These need an image made for a console with a glitch chip (RGH).

- **XeLL:** choose "Restart with the eject button" in the bar's menu (…). It looks for a
  network first, so it takes up to two minutes until it shows the fuses and keys. Keep
  those to yourself.
- **Packages** such as XeXMenu are installed like any other on the hard drives page, and are
  then under My Games.
- **Folders** such as Freestyle Dash go on a drive with the command line, while the console
  is off: `xeos disk copy DRIVE.img FOLDER`. `xeos` is not part of the download; see
  [DEVELOPMENT.md](DEVELOPMENT.md) to build it. Start their `default.xex` with XeXMenu.
  DashLaunch starts it by itself if the drive has a `launch.ini` that says so.

## Taking it with you

Make a folder called `user` next to the program. Settings, console files and drives are
then kept in there, instead of in your account.
