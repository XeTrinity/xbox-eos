# Using xbox-eos

## Two ways to start

The console setup page has both. You can set up both and switch while the console is off. They share
your drives.

- **Microsoft's update** is downloaded from Microsoft's own server and needs nothing else. Under "Other
  versions" are the twelve that Microsoft still has. "Select a file I have" takes a system update for USB
  sticks that you downloaded yourself, as a ZIP file, or only the package in it (`su...`), which has little
  text without a [NAND backup](#known-issues). It has to be dashboard 16091 or newer: older updates
  [do not have all that is needed](CONSOLES.md#microsofts-updates). The console's serial number, which it
  wants before it formats a hard drive, is twelve zeros.
- **My own console** needs [the files of your Xbox 360](KEYS.md), and does all that is described here.

## Controls

A gamepad works as soon as it is plugged in. On the keyboard, unless you change it in the
settings before you start the console:

| Console | Keys | | Console | Keys |
|---|---|---|---|---|
| A, B | Enter or Space, Backspace | | Left stick | W A S D, F to click |
| X, Y | X, Y | | Right stick | I J K L, H to click |
| Start, Back | Tab, ` | | Bumpers | Q, O |
| D-pad | Arrow keys | | Triggers | E, U |
| Guide | Home | | | |

On Windows the guide button of a gamepad opens Game Bar as well. To stop that, turn it off in the
Windows settings, under Gaming > Game Bar. The controller part of the launcher's settings opens them.

A mouse can work the dashboard and the Guide too. Choose how in the launcher's settings before you
start the console:

- **Pointer:** what you point at is selected, and a click opens it. Tabs, the blades of the Guide and
  the arrows below a list can be clicked as well. In dashboards up to 2.0.13604.0, a click on a channel
  or a card brings it to the front, and another click on the front card opens it.
- **Stick:** click the picture, and the mouse is the left stick. Left is A. Esc gives the mouse back.

With either, right is B, the middle button opens and closes the Guide, also in games, and the side
buttons are the bumpers. Otherwise the mouse does nothing in games. Move it to the top of the window
for the bar.

| Key | |
|---|---|
| Esc, or move the mouse | Bar with pause, restart, disc, drives, volume and off |
| F5, F9 | Quick save, quick load: one for each disc, each way to start and each region |
| F8 | Pause |
| F11 | Full screen |
| F3 | How well the game runs, and what holds it up: a little, then all, then nothing |
| Shift+F3 | Record the last 10 seconds, to see why the game stuttered. F12 shows them |
| F12 | Developer view |

A quick save stops working once the console writes to one of its drives, for example because the game
saved, or once you expand one. It needs the drives that were connected when it was made. To put a USB
drive back for it, pause first: a console that runs writes to a USB drive as soon as you connect it.

## Games

- With the files of your own console, games also need its [security value](KEYS.md#security_value).
- With Microsoft's update, games from every region start. In the settings you can choose one region
  instead, from the next time the console starts. Your own console keeps its region: if it says "Wrong
  Region", the game was made only for consoles sold elsewhere.
- One marked "Download" was not made from a disc. A normal console refuses it, but it starts here.
- If your dump has the disc's security sector, put it next to the image under the same name, with
  `.security` or `.ss`. Without one, the emulator makes one up and has it accepted.
- A game can stutter or miss an object for a few frames the first time it does something.
- "Faster drives" in the settings makes loading a little shorter, from the next time the console
  starts. No real console has such drives, so turn it off if a game misbehaves.
- Many games show their name and picture only after they have run once. To choose a cover yourself,
  right-click the game.

## Drives

- Only drives made here can be used, so that a dump of a real one is never written to. On Windows
  they need a disk with NTFS.
- The console takes one hard drive and two USB drives at a time. Its storage settings call a USB drive
  a memory unit or a USB storage device.
- USB drives can be connected and disconnected while the console is on: on the drives page, under
  "Drives" in the bar of the console's window, or by dropping one on that window. As on a real console,
  do not pull one while the console saves to it. The hard drive can only be changed while the console is
  off, because the console looks for one only when it starts.
- "Expand" gives a hard drive more room, up to 2000 GB, and keeps what is on it. Meanwhile your disk needs
  room for a second copy of that.
- A new USB drive has to be formatted by the console: Settings, System, Storage, Unformatted. The
  console uses no more than 32 GB of one. A drive it formatted as a USB storage device works on the
  console, but the drives page cannot show what is on it or install anything there.
- You can use the same drives with another dashboard version. Take a USB drive of 16 GB or less if one of
  them is 15574 or older: those cannot read a 32 GB drive that a newer dashboard formatted. Such a
  drive is left out of the console, and goes back in by itself once you use a newer dashboard.
- Packages (games, demos and add-ons) are installed on the drives page. If one has a `.data`
  folder, keep it beside the package.
- A purchased game starts only on the console or with the profile that bought it. An `.xcp` straight
  from Microsoft's servers is listed but does not start.
- Do not move profiles or saves to a real Xbox 360 that were made on a console started from Microsoft's
  system update. It takes them for corrupted, because no real console signed them.

## XeLL and homebrew

These need an image made for a console with a glitch chip (RGH).

- **XeLL:** choose "Restart with the eject button" in the bar's menu (…). It can take two minutes
  until it shows the fuses and keys. Keep those to yourself.
- **XeXMenu** and other packages are installed on the drives page and are then under My Games.
- **Freestyle Dash** and other folders go on a drive with `xeos disk copy DRIVE.img FOLDER`, while the
  console is off. You have to [build `xeos`](DEVELOPMENT.md#build) yourself. Start their
  `default.xex` with XeXMenu.

## Your files

Your NAND backup is never written to. What your console changes, such as its settings, is kept in your
`user` folder in a `console-settings-….bin` for each backup. Delete it while the console is off to have
the console as it is in the backup. A system update that the console installs does not last.

Removing a console deletes nothing: its files stay in your `user` folder, with `-old-1` in their
names. System updates are in its folder `updates`, and you can delete them on the console setup page. To
take everything with you, make a folder called `user` next to the program, and it is kept
in there instead of in your account.

## Known issues

- **Korean, Japanese and Chinese with Microsoft's update:** Korean letters are missing, and so are some
  Chinese and Japanese ones, or they have another shape. The update does not have the console's whole
  fonts, and we may not hand them out. If you have set up your own console too, all letters are there:
  they are taken from its NAND backup.
