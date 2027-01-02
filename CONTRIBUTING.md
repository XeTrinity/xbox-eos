# Contributing

The most useful thing you can do here needs no code: run a game or a console that nobody has
tried, and [say what happened](#report-a-problem). See [which consoles and dashboard versions
we still need](docs/CONSOLES.md#what-we-still-need).

Code is welcome when it fixes a bug.

## Report a problem

Search the issues first. If yours is there, add what you saw to it. Otherwise open one with:

- what you did, what you expected and what happened, with a picture if it shows
- the console (such as Trinity or Corona 4 GB) and the game
- your operating system, processor and graphics card
- the version, or the commit you built

**Never attach console files**: no NAND backups, keys, fuses, disc images or saved states. A saved
state holds your keys. Read logs before you post them. Do not ask for or link to keys, system
files or games.

## Report a game

[The list of games](docs/COMPATIBILITY.md) needs no long session: 15 minutes with a game that is not in it, or
with a report that is old, help.

1. Start the disc and go as far as you like. Note how long it ran.
2. Find [the highest state](docs/COMPATIBILITY.md#how-far-they-get) whose test the game passed while you
   looked. How fast it runs and what looks wrong do not change the state: they go beside it.
3. Write it in [docs/compatibility.toml](docs/compatibility.toml), which begins with what each line means.
   Replace the report that is there, even if you got less far than somebody did before.
4. Run `bun scripts/compatibility.ts`, which writes the page and tells you if something is missing.

No Bun? Open an issue with the same facts. No pictures of games in the repository, please: put them
in the issue or the pull request.

`bun scripts/compatibility.ts --old 90` lists the reports that are older than 90 days.

## Rules for a pull request

These apply to drafts too.

### Fix a bug

A crash, a wrong picture, a game that stops and a real slowdown are bugs. A change to how something
is meant to work is a feature, even if you call it a fix.

A small fix for an obvious bug needs no issue. For a larger one, link the issue that shows the bug.
For a feature, link the issue where a maintainer agreed to it.

### One problem per pull request

Include everything that one fix needs: [AGENTS.md](AGENTS.md#hit-every-surface) lists the places a
change tends to miss. A second fix or a cleanup goes in its own pull request.

### Title

Use a [conventional commit](https://www.conventionalcommits.org) title, `type(scope): result`. Say
in plain words what is better now, not what you did to the code.

| Write | Not |
|---|---|
| `perf(cpu): games no longer slow down when six threads are busy` | `Let the console's threads run freely` |
| `fix(gpu): Halo: Reach decals no longer flicker` | `fix(gpu): move slope offset to the vertex shader` |

- **Types:** `fix`, `perf`, `feat`, `docs`, `test`, `refactor`, `build`, `ci`, `chore`.
- **Scope:** the part that changed, such as `cpu`, `jit`, `gpu`, `audio`, `boot`, `devices`,
  `storage`, `launcher`, `view`, `cli` or `linux`. Leave it out if no single one fits.

Commit messages follow the same rule. Older history does not, so do not copy its style.

### Show that it works

Say how you found the bug, how you checked the fix and what you saw. "Tests pass" is not evidence.

- **Drawing or launcher:** pictures from before and after. Upload them to the pull request, do not
  commit them.
- **Speed:** numbers from before and after, measured in the same sitting with `xe-view --bench`.
- **CPU, devices or drawing:** boot a console to the dashboard, and name the console.

Say what you could not check, for example because you do not have the console.

### AI tools

They are fine; much of this project was made with them. The pull request is still yours. Name the
model and the tool, read every line, and be able to answer questions about it. Do not let an agent
open pull requests or answer reviewers without you.

### Keep it mergeable

You can have three pull requests open at a time. One that has conflicts and no activity for a week
may be closed.

## If yours is closed

Fix what was wrong and comment on it, or open a smaller one that links to it. Repeated pings,
automated spam and second accounts get you banned.

## Setup

[docs/DEVELOPMENT.md](docs/DEVELOPMENT.md) says how to build, and
[AGENTS.md](AGENTS.md#check-your-work) what to run before you are done.

Your contribution is under the project's license, [GPL-3.0-or-later](LICENSE).
