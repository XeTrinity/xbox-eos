# Using xbox-eos

## Controls

"Dashboard" starts the console without a disc. A gamepad works as soon as it is
plugged in. On the keyboard:

| Console | Keys | | Console | Keys |
|---|---|---|---|---|
| A, B | Enter or Space, Backspace | | Left stick | W A S D, F to click |
| X, Y | X, Y | | Right stick | I J K L, H to click |
| Start, Back | Tab, ` | | Bumpers | Q, O |
| D-pad | Arrow keys | | Triggers | E, U |

The settings page has a controller that shows what you press, and changes any of
these before you start the console. It also has the accent colour, full screen,
and what to turn off if a game misbehaves.

Move the mouse, or press Esc, for the bar at the top of the console's window. It
pauses, restarts, saves and loads, changes the disc, sets the volume and turns the
console off. It goes away by itself; after Esc it stays until you press Esc again.

| Key | |
|---|---|
| F5, F9 | Quick save, quick load: one for each disc |
| F8 | Pause |
| F11 | Full screen |
| F3 | Frame times over the picture |
| F12 | Developer view: what the machine is doing |

A quick save fits the hard drive as it was. Once the console has written to its
drive, for example because the game saved, an older quick save is refused.

The first time a game does something, its code and shaders have to be
translated, which can make it stutter, and an object may be missing for a few
frames. They are kept for the next time.

## Games

In the launcher, add the folder with your disc images, then press Play on one. An
image that cannot work says why.

You can use an `.iso` of the whole disc or only of the game's part. One made from
a download instead of a disc does not start. Games also need the security value
(see [KEYS.md](KEYS.md)), because the console decrypts them with it.

A real console checks that a disc is genuine. For an image that has no security
sector the emulated drive makes one up, and the check is told to accept it. If you
have the real one, put it next to the image under the same name with `.security` or
`.ss` (redumper with an OmniDrive makes it), and the console does the real check.

Play turns the console on with the disc in its drive. When the
dashboard is there, the game is already chosen: press A (Enter) to start it.

The buttons beside the search show the games as cards, covers or a list. A disc has
only a small icon, so for a cover right-click the game and choose a picture of your
own.

Many games have their name and picture encrypted on the disc. The library learns
them the first time the game runs.

## Hard drives

Setting up a console gives it an empty hard drive. On the hard drives page you
can make others from 8 to 2000 GB, choose the one in the console, see what is on
them, copy files out, and install packages: games, demos and add-ons as a
console's drive has them (with the `.data` folder next to the file, if there is
one), or as an `.xcp`. A drive is a file that starts small and grows with what is
on it. Only drives made here can be used, so that a dump of a real one is never
written to.

The console decides whether a package may be played. A purchased game names the
console or profile that bought it, and starts only there. An `.xcp` straight from
Microsoft's servers names nobody: the console lists it but does not start it.

## Taking it with you

Make a folder called `user` next to the programs. Settings, console files and
drives are then kept in there, instead of in your account.
