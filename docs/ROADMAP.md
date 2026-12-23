# Roadmap

| Milestone | Goal | State |
|---|---|---|
| M0 NAND tool | Parse, verify and decrypt a real dump | Done for Corona 16MB, except CF/CG in the tool (CD decrypts them in the emulator). |
| M1 CPU | PowerPC, FPU, VMX/VMX128 | Interpreter and recompiler with identical results. Missing: exact inexact flags (XX, FR, FI) and floating-point traps. |
| M2 Boot harness | Run the console's own bootloaders from reset | Done: CB_A, CB_B, CD, hypervisor. |
| M3 Kernel | MMU, interrupts, threads, devices | Works, with USB and a wired controller, hard drive, DVD drive, tray and clock. Missing: audio, network. |
| M4 GPU | Command processor, shaders, EDRAM, display | Works in software. Missing: anisotropic filtering, shader memory export, gamma ramp on scan-out. |
| M5 Dashboard | It shows and can be used | Done. |
| M6 Games | Speed, sound, game discs | Data discs can be read. Game discs need the security sector and the challenges about it. |

## Next steps

1. Drawing on the host's graphics card: software drawing takes most of the
   time of every frame.
2. Audio output, then the XMA decoder.
3. Game discs, which need a dump that includes the security sector.
4. Run the six hardware threads on several host threads. One host core runs
   roughly 300 million instructions a second, too few for a game that keeps
   all six busy. This gives up runs that repeat exactly, so the current
   scheduler has to stay as an option.
