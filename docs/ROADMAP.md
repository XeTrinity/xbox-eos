# Roadmap

| Milestone | Goal | State |
|---|---|---|
| M0 NAND tool | Parse, verify and decrypt a real dump | Done for both Coronas (16 MB and 4 GB) and a Trinity, except CG in the tool (CD decrypts it in the emulator). |
| M1 CPU | PowerPC, FPU, VMX/VMX128 | Interpreter and recompiler with identical results. Missing: exact inexact flags (XX, FR, FI) and floating-point traps. |
| M2 Boot harness | Run the console's own bootloaders from reset | Done: CB_A, CB_B, CD, hypervisor. |
| M3 Kernel | MMU, interrupts, threads, devices | Works, with USB and a wired controller, hard drive, DVD drive, tray, clock and analog audio. Missing: digital audio, network, page protection (a store to a read-only page succeeds). |
| M4 GPU | Command processor, shaders, EDRAM, display | Works in software and on the graphics card ([GRAPHICS.md](GRAPHICS.md)). Missing: anisotropic filtering, shader memory export, gamma ramp on scan-out. |
| M5 Dashboard | It shows and can be used | Done. |
| M6 Games | Speed, game discs | Packages can be installed on the hard drive, and the console lists them. None with a valid license has been tried; homebrew starts on RGH images. Call of Duty 4 runs from a dumped disc into its first mission. It keeps up with the console there. |

## Next steps

1. Bring multiplayer matches of Call of Duty 4 up to full speed, and play
   beyond the first mission.
2. Try other games.
