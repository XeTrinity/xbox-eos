# Roadmap

| Milestone | Goal | State |
|---|---|---|
| M0 NAND tool | Parse, verify and decrypt a real dump | Done for Corona 16MB, except CF/CG in the tool (CD decrypts them in the emulator). |
| M1 CPU | PowerPC, FPU, VMX/VMX128 | Interpreter and recompiler with identical results. Missing: exact inexact flags (XX, FR, FI) and floating-point traps. |
| M2 Boot harness | Run the console's own bootloaders from reset | Done: CB_A, CB_B, CD, hypervisor. |
| M3 Kernel | MMU, interrupts, threads, devices | Works, with USB and a wired controller, hard drive, DVD drive, tray, clock and analog audio. Missing: digital audio, network. |
| M4 GPU | Command processor, shaders, EDRAM, display | Works in software and on the graphics card ([GRAPHICS.md](GRAPHICS.md)). Missing: anisotropic filtering, polygon offset, shader memory export, gamma ramp on scan-out. |
| M5 Dashboard | It shows and can be used | Done. |
| M6 Games | Speed, game discs | Packages can be installed on the hard drive, and the console lists them. None with a valid license has been tried. Call of Duty 4 runs from a dumped disc into its first mission. Menus and videos keep up with the console, the mission does not. |

## Next steps

1. Bring the first mission up to full speed (about 1500 draws a frame) and
   play it through.
2. Try a game with `--parallel`, and make that the viewer's default if it
   holds up. Only the boot, the dashboard and small test programs have run
   with it so far (`xe-machine/src/parallel.rs`).
3. Give the graphics processor a host thread of its own. All CPU threads now
   stand still while it takes in commands.
