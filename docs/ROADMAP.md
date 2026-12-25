# Roadmap

| Milestone | Goal | State |
|---|---|---|
| M0 NAND tool | Parse, verify and decrypt a real dump | Done for both Coronas (16 MB and 4 GB) and a Trinity, except CG in the tool (CD decrypts it in the emulator). |
| M1 CPU | PowerPC, FPU, VMX/VMX128 | Interpreter and recompiler with identical results. Missing: exact inexact flags (XX, FR, FI) and floating-point traps. |
| M2 Boot harness | Run the console's own bootloaders from reset | Done: CB_A, CB_B, CD, hypervisor. |
| M3 Kernel | MMU, interrupts, threads, devices | Works, with USB and a wired controller, hard drive, DVD drive, tray, clock and analog audio. Missing: digital audio, network, page protection (a store to a read-only page succeeds). |
| M4 GPU | Command processor, shaders, EDRAM, display | Works in software and on the graphics card ([GRAPHICS.md](GRAPHICS.md)). Missing: anisotropic filtering, shader memory export, gamma ramp on scan-out. |
| M5 Dashboard | It shows and can be used | Done. |
| M6 Games | Speed, game discs | Packages can be installed on the hard drive, and the console lists them. None with a valid license has been tried; homebrew starts on RGH images. Four games from dumped discs get into the game, see below. The console's time keeps up with real time in all of them, but not all get as many pictures done as they could show. |

## Games

Tried from dumps of the discs, with a Corona with 16 MB, kernel 17502, drawn on the
graphics card. All four also start with kernel 17559. Nobody has played any of them
for long. The pictures per second are over 12 seconds in one place in the game, on a
GeForce RTX 2080. How many a console makes there was not measured.

| Game | How far | Pictures per second | Known problems |
|---|---|---|---|
| Call of Duty 4 | First mission | 60 | Multiplayer matches were too slow when last tried. |
| Grand Theft Auto: Episodes from Liberty City | In the open world in both episodes | 26 to 40 | Dips to about 20. |
| Halo: Reach | First mission, on foot | 30, its limit | Dark areas have green bands for a moment after a cut in a cutscene. It is not known if a console shows them. |
| Skate 3 | In the open world | 59 | Its sound was not checked. |

## Next steps

1. Get rid of the dips in the games above, and try multiplayer matches of Call of
   Duty 4 again.
2. Play further in them.
3. Try other games.
