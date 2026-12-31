# Consoles and dashboard versions

We have tried three Xbox 360s. We would especially like to hear from anyone with an older
Xbox 360 or a console that was never updated. A black screen is worth reporting too.

[What we support](#what-we-support) · [How to help](#how-to-help) · [What we tried](#what-we-tried)

**If your console has never been updated, leave it that way.** An update can burn fuses, and that
cannot be undone. Do not update your console or try to put an older dashboard on it for this test.
All testing here is done on a PC.

## What we support

| Dashboard | What to expect |
|---|---|
| 17559, the newest | Everything. New features are made for it and tried with it. |
| Older ones that start | The basics: a controller works, games run, and your drives are safe. A feature such as the mouse may not work. |

If you have no reason to choose another one, use 17559. A problem with an older dashboard is still worth
reporting, but the newest comes first.

## What we still need

### Consoles

| Xbox 360 | Boards we have not tried |
|---|---|
| Original case | Xenon, Zephyr, Falcon, Opus and Jasper |
| Xbox 360 S | Trinity with a separate 4 GB memory board |
| Xbox 360 E | Winchester |

The emulator has the devices of a slim Xbox 360. An earlier console may not start. It emulates
16 MB of flash or the Corona's 4 GB. It does not emulate the 256 or 512 MB of flash in some Jaspers,
or the separate 4 GB memory board in some Trinity consoles.

Another Trinity or Corona helps too, especially one from a different region or with an old
dashboard.

### Dashboard versions

We have not tried an original backup from a console that was never updated. All our own backups had
dashboard 17511.

We would also like to hear about:

- Any version missing from [the table](#what-we-tried), including 12611, 13146, 14699, 16197, 16756
  and 17489. There are more: we have no complete list.
- 8955 or older, from before the Xbox 360 S.
- 9199 on a Corona.
- 12416 or 12625 on a Corona. Both stopped on ours.

## How to help

1. Get [your own console's files](KEYS.md) and set them up in the launcher.
2. Open **Console setup**. Look for the board name in the heading and **Dashboard** and **Storage**
   below it. If something is missing, say so.
3. Press **Turn on** in the launcher. Tell us what appeared, even if the screen stayed black.
4. If the dashboard comes up, try moving around in it. You can also try sound, a dump of one of your
   game discs and a hard drive made in the launcher.

**Never post or send console files.** That includes NAND backups, keys, fuses, update files, disc
images and saved states. A saved state holds your keys. Leave out pictures that show keys or a serial
number. Nobody from this project will ask for these files.

Search the [issues](https://github.com/XeTrinity/xbox-eos/issues) for your board and dashboard
version. If someone has already reported the same thing, add what you saw. Otherwise open an issue
with as much of this as you know:

```
Board and storage (such as Falcon, 16 MB):
Dashboard version (such as 2.0.14699.0):
Region, if known:
Console's own backup, or an image made on a PC (which kind):
What appeared on screen:
Controller, sound, game and hard drive, if tried:
xbox-eos version:
Operating system, processor and graphics card:
```

### If you have built xeos

You can skip this part. `xeos` is not in the download, so it only works if you
[built the project](DEVELOPMENT.md#build). If the dashboard did not come up, it can tell us how far
the boot got.

**Never post the full output. It can contain your keys.**

Run this from the project folder, with your console's files set up there:

```
target/release/xeos boot --lax --steps 7000000000
```

For 13604 and older, the boot animation takes longer. Use this instead:

```
target/release/xeos boot --lax --parallel --steps 26000000000
```

Copy only these lines, if present:

- The line beginning with `STOPPED`.
- The last three entries under `-- POST codes`.
- The last entry under `-- boot stages`.

Stop at the next heading. Leave everything else out.

`STOPPED: step limit` means the run reached the number of instructions you gave it. It does not tell
us why the dashboard did not appear.

## What we tried

We used a Trinity with 16 MB, a Corona with 16 MB and a Corona with 4 GB. All three had dashboard
17511. Every other version in the table was an image made on a PC from those backups.

**Works** means the dashboard appeared and we could move around in it with a controller.

The table uses the build number. For example, 17511 is the dashboard the launcher calls 2.0.17511.0.

| Dashboard | Trinity 16 MB | Corona 16 MB | Corona 4 GB | Fuse file | Game disc started on |
|---|---|---|---|---|---|
| 17559 | Works | Works | Works | Original | All three |
| 17511 | Works | Works | Works | Original | All three |
| 16202 | Works | Works | Works | Original | Corona 16 MB |
| 15574 | Works | Works | Works | Original | Trinity, Corona 4 GB |
| 14719 | Works | Works | Works | One row set back | Trinity |
| 13604 | Works | Works | Works | One row set back | Corona 16 MB |
| 13599 | Works | Works | Works | One row set back | Corona 4 GB |
| 12625 | Works | Stops in CD | Stops in CD | One row set back | Trinity |
| 12416 | Works | Stops in CD | Stops in CD | One row set back | Trinity |
| 9199 | Works | Not tried | Not tried | One row set back | Trinity |

- **Original** means we used the console's own fuses.
- **One row set back** means we changed one row in a copy of the fuse file, for the emulator only.
  Nothing was changed on the consoles.
- **Stops in CD** means the fourth bootloader stopped. We do not know why.

Images made for a glitch chip (RGH) also started, with the consoles' own fuses: 17559, 15574 and
13604 on all three, and 9199 on the Trinity.

The last column lists successful starts. It does not say how far a game ran or whether it was tried on
the other consoles. For each version from 16202 down, we also tried sound on at least one console.

On the Trinity, every version in the table showed a hard drive made in the launcher and could rename
it. Each one also formatted a USB drive and then showed its free space. We also moved drives between
versions. 9199 signed in with a profile that 15574 had saved on the hard drive. For USB drives, see the
size limit in the [guide](GUIDE.md#drives).

The [boot log](BOOT_LOG.md#older-kernels) has the details for developers.

## Sources

- Boards and storage: [Free60](https://free60.org/Hardware/Console/Revisions/) and
  [J-Runner with Extras](https://github.com/Octal450/J-Runner-with-Extras).
- Dashboard versions: [Free60](https://free60.org/System-Software/Kernel/),
  [HandWiki](https://handwiki.org/wiki/Software:Xbox_360_system_software) and the version folders in
  xeBuild.
