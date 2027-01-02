# AGENTS.md

xbox-eos (Xbox Emulated OS) is a low-level Xbox 360 emulator in Rust. It runs the
console's real system software. These rules hold for every change, whoever or
whatever writes it. What a maintainer asks for wins over them.

[docs/DEVELOPMENT.md](docs/DEVELOPMENT.md) has the layout and the command line. Read
[docs/BOOT_LOG.md](docs/BOOT_LOG.md) before touching boot or devices, and
[docs/GRAPHICS.md](docs/GRAPHICS.md) before touching drawing.

# Goals

- **Match the console 1:1.** What programs see and do here should be what they see and do on
  a real Xbox 360. A difference is a bug, even if no game is known to notice it.
- **Then improve on it.** Running faster, loading faster and what makes the emulator nicer to
  use are welcome, as long as games keep working as on a console.
- **Everything new belongs to one of three parts.** Say which one before you build it:
  1. **The console:** kernel, devices, dashboard, games. It does what a real Xbox 360 does and
     nothing more. We do not change Microsoft's dashboard or make our own.
  2. **The emulator around it:** launcher, window, mouse and keyboard, saved states, speed,
     changing drives. New features go here, where programs on the console do not notice them.
  3. **Add-ons:** mods, plugins, homebrew dashboards. Off unless the user wants them, and loaded
     as on a modified console.
- **Dashboard 17559 has full support.** Features are made for it and checked with it. Older ones
  get the basics: they start, a controller works, games run, and data on drives is safe. A
  feature may be missing there, but must not break those.
- **Two ways to start, both kept.** From the user's own NAND files, which run the console's
  whole boot chain, and from Microsoft's system update with our own kernel
  (`crates/xe-kernel`), which needs no console. Do not break or drop one for the other.
- **A NAND is the user's own console.** It runs as it is: the emulator does not update it, patch
  it or offer another dashboard for it. What the console itself writes is kept in a file of its
  own. Choosing a dashboard is for Microsoft's system update.
- **Modified consoles and homebrew are supported,** and that is to grow: images for a glitch
  chip (RGH), XeLL, unsigned programs. Loading mods and playing together over a network are
  planned. Do not build anything that shuts them out.

# Never

- **Never commit, upload, paste or print a user's console files**: NAND dumps, keys,
  fuses, disc images. Saved states, memory dumps, code caches and decrypted output
  hold the same data. `user/` is ignored by git; keep such files there, and check
  `git status` before you commit. Do not send them to an online service.
- **Never add Microsoft code, keys, or data out of a console**, tests included. If the
  emulator needs some, it takes it from the user's own files while running. The one
  exception, decided by the maintainer, is the key to game discs in
  `crates/xe-kernel/src/xex.rs`. It is no precedent for another one.
- **Never use leaked source or SDKs.** Other emulators and open source projects are
  for facts: write what you learned in your own words and name the source. Copy no code.
- **Never fake a result.** No special cases for one game, no made-up value to get past
  a check. Where something can only work by standing in for the console, do it openly in
  `crates/xe-machine/src/hle.rs` and say so in the file's header.
- **Never write to a user's hard drive image or settings in a test.** Use a copy or
  `--hdd-scratch`. Do not close an emulator window you did not open.

# Hit every surface

The most common defect in this repo is a change that works on the path you tested and is missing everywhere else. Before calling work done, walk this list and say which entries applied:

- **CPU.** An instruction lives in the interpreter (`xe-cpu`), the recompiler (`xe-jit`)
  and the disassembler. The first two must give identical results.
- **Renderers.** Software (`xe-gpu/src/draw.rs`) is the reference; the graphics card
  (`xe-gpu/src/host`) has to match it. `xeos boot --compare DIR` shows differences.
- **Threads.** The console runs on one host thread (`Machine::run_slice`) or on several
  (`xe-machine/src/parallel.rs`).
- **Memory.** Devices reach it through `xe-machine/src/dma.rs`, never `Soc::ram`: the
  graphics card may hold the newest copy.
- **Saved states.** If what a state holds changes, change `STATE_FORMAT` in
  `xe-machine/src/lib.rs`.
- **Programs.** The launcher, the console window (`xe-view`) and the command line
  (`xeos`). What they share belongs in `xe-boot`, not in a copy.
- **Settings.** `xe-boot/src/settings.rs`, the launcher's `src-tauri/src/settings.rs`,
  `src/native.ts` and `src/settings.tsx`, and what `xe-view` does with it.
- **Consoles.** Raw NAND (16 MB) and eMMC (4 GB); Trinity and Corona; stock images and those
  for a glitch chip. And our own kernel, which has no NAND at all.
- **Discs.** Images with a real security sector and images without one.
- **Launcher.** All three library views (cards, covers, list), and every state: empty,
  loading, failed, console running.
- **Systems.** Code for one operating system needs an answer for the others. Say which
  you ran it on.
- **Libraries.** After adding, updating or removing one, run `bun scripts/licenses.ts` and
  include `THIRD-PARTY-LICENSES.txt`. Keep both `Cargo.lock` files on the same versions.
  Do not add a license to `about.toml` without asking.
- **Docs.** Correct what the change made wrong, the games in `docs/compatibility.toml` and the known gaps in
  `docs/DEVELOPMENT.md` included.

# Check your work

```
cargo fmt --all
cargo clippy --workspace --all-targets --release
cargo test --workspace --release -- --test-threads=4
cargo test --workspace --test against_interpreter   # after a change to xe-cpu or xe-jit
bun scripts/dashboards.ts --updates DIR             # after a change to the CPU, devices, drawing or our kernel
bun test scripts                                    # after a change to a script
cd launcher && bun install && bun run build         # after a change to the launcher's page
```

- More tests at a time can run out of graphics memory ("Out of Memory" from wgpu).
- Add no new warnings. Do not call a failure old before you have seen it without your
  change.
- The launcher is a workspace of its own. After a change to `xe-boot`, `xe-view` or
  `launcher/src-tauri`, also run `cargo clippy` in `launcher/src-tauri`.
- Always run `cargo fmt`. In `launcher/src-tauri` and `tools/security-value` it has to run
  separately. Tables that read better by hand are exempt with `#[rustfmt::skip]`.
- Tests cannot show that a console still boots, since they have no console files.
  `scripts/dashboards.ts` does, with Microsoft's updates: 17559 after every change to the
  CPU, devices, drawing or our kernel, `--groups` before something big is merged, and
  `--all` before a release. Add `--nand DIR` if you have a console of your own. If you have
  neither, say that this was not checked.
- Open a window only for what that cannot tell: graphics problems, sound and speed.
- To look for a bug, run without `--parallel`: only then does a run repeat exactly.
- For a claim about speed, measure before and after in the same sitting with
  `xe-view --bench`, and give both numbers.

# Code

- Make the smallest change that solves the problem. No unrelated cleanup, and no new
  dependency without a reason.
- A logic bug gets a failing test first, in the test file that covers that part. Test
  behavior, not the implementation. No sleeps or timing in tests.
- Comment only what the code cannot show: a hardware quirk, an order that matters, a
  tradeoff. Say where a hardware fact comes from, or that it was observed. Never tell
  what changed or how you found it.
- Each new `unsafe` block gets a `SAFETY:` comment that says why it holds.
- Files from a user or a disc can be damaged: return an error, do not panic.
- Use Bun, never npm or node.
- Do not commit plans, notes, logs or scratch files.

# Commits and pull requests

Use the skills `file-pr` and `leaving-pr-comments` in `.agents/skills`.

- Commit, push, or open a pull request or issue only when the person you work for asks.
- Titles of commits and pull requests are conventional commits in plain words:
  `perf(cpu): games no longer slow down when six threads are busy`. Older history is
  not, so do not take your style from it. [CONTRIBUTING.md](CONTRIBUTING.md#title) has
  the types and scopes.
- One problem per pull request. Fill in `.github/pull_request_template.md`, briefly.
- Say which AI tools were used and for what. The person who submits it has read it,
  understands it and can answer questions about it.
- Do not answer reviewers or comment on your own. Post only what the person you work for
  asked you to post.
